# The ordinary host owns all probe processes. Only the fixture controls
# the disk. Disconnecting at any barrier also ends the fixture.
#requires -Version 7.0
param([Parameter(Mandatory)][string]$Probe)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or [Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture -ne 'X64') {
    throw 'the remount supervisor requires Windows x64'
}
if (![IO.Path]::IsPathFullyQualified($Probe) -or [IO.Path]::GetFileName($Probe) -ne 'remount_probe.exe' -or
    ![IO.File]::Exists($Probe)) {
    throw 'expected the full path to remount_probe.exe'
}

Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

public static class ItoRemountOwner {
    [DllImport("kernel32", SetLastError=true)]
    static extern bool GetNamedPipeClientProcessId(SafePipeHandle pipe, out uint processId);
    [DllImport("kernel32", SetLastError=true)]
    static extern bool TerminateProcess(SafeProcessHandle process, uint exitCode);

    public static uint Client(SafePipeHandle pipe) {
        uint processId;
        if (!GetNamedPipeClientProcessId(pipe, out processId))
            throw new Win32Exception(Marshal.GetLastWin32Error());
        return processId;
    }
    public static void Terminate(SafeProcessHandle process) {
        // Match the forced status used by Rust's Windows Child::kill.
        if (!TerminateProcess(process, 1))
            throw new Win32Exception(Marshal.GetLastWin32Error());
    }
}
'@

function New-FixturePipe($Session) {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    try {
        $principal = [Security.Principal.WindowsPrincipal]::new($identity)
        if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
            throw 'start the probe supervisor as an ordinary user'
        }
        # CurrentUserOnly may compare elevation too. The two halves must
        # share a user SID while only the fixture has an elevated token.
        $network = [Security.Principal.SecurityIdentifier]::new(
            [Security.Principal.WellKnownSidType]::NetworkSid, $null)
        $acl = [IO.Pipes.PipeSecurity]::new()
        $acl.SetAccessRuleProtection($true, $false)
        $acl.AddAccessRule([IO.Pipes.PipeAccessRule]::new($network, 'FullControl', 'Deny'))
        $acl.AddAccessRule([IO.Pipes.PipeAccessRule]::new($identity.User, 'FullControl', 'Allow'))
        return [IO.Pipes.NamedPipeServerStreamAcl]::Create(
            "ito-remount-$Session", 'InOut', 1, 'Byte', 'Asynchronous', 512, 512, $acl)
    } finally {
        $identity.Dispose()
    }
}

function Send-ProbeBytes($Stream, $Text) {
    $bytes = [Text.Encoding]::ASCII.GetBytes($Text)
    if (!$Stream.WriteAsync($bytes, 0, $bytes.Length).Wait(5000) -or !$Stream.FlushAsync().Wait(5000)) {
        throw 'timed out writing to the fixture or probe'
    }
}

function Read-ProbeFrame($Stream, $Stage, $Timeout = 30000, [switch]$End) {
    # Require LF even on the last frame. An unterminated line or a reader
    # error cannot prove a successful handoff or a clean end of stdout.
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $byte = [byte[]]::new(1)
    $frame = ''
    while ($frame.Length -le 80) {
        $read = $Stream.ReadAsync($byte, 0, 1)
        $left = $Timeout - $timer.ElapsedMilliseconds
        if ($left -le 0 -or !$read.Wait([int]$left)) { throw "$Stage timed out" }
        if (!$read.Result) {
            if ($End) { return }
            throw "$Stage disconnected before its barrier"
        }
        if ($End) { throw "$Stage produced unexpected output after its barrier" }
        if ($byte[0] -eq 10) { return $frame }
        if ($byte[0] -lt 32 -or $byte[0] -gt 126) { throw "$Stage sent a malformed frame" }
        $frame += [char]$byte[0]
    }
    throw "$Stage exceeded the frame limit"
}

function Start-RemountProbe($Stage, $ProfilePath) {
    $info = [Diagnostics.ProcessStartInfo]::new($Probe)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardInput = $true
    $info.RedirectStandardOutput = $true
    $info.StandardInputEncoding = [Text.Encoding]::ASCII
    $info.ArgumentList.Add($Stage)
    $info.ArgumentList.Add($ProfilePath)
    return [Diagnostics.Process]::Start($info)
}

function Close-RemountProbe($Child) {
    try {
        if (!$Child.HasExited) {
            $Child.Kill()
            if (!$Child.WaitForExit(10000)) { throw 'probe cleanup timed out' }
        }
    } finally {
        $Child.StandardInput.BaseStream.Dispose()
        $Child.StandardOutput.BaseStream.Dispose()
        $Child.Dispose()
    }
}

function Invoke-RemountCheck($Stage, $ProfilePath, $Expected) {
    $child = Start-RemountProbe $Stage $ProfilePath
    try {
        $output = $child.StandardOutput.BaseStream
        if ((Read-ProbeFrame $output $Stage) -cne $Expected) { throw "$Stage failed its check" }
        Read-ProbeFrame $output $Stage -End
        if (!$child.WaitForExit(5000) -or $child.ExitCode -ne 0) { throw "$Stage failed to exit cleanly" }
        Write-Host $Expected
    } finally {
        Close-RemountProbe $child
    }
}

function Test-RemountOwner($Pipe, $Drive, $ProfilePath) {
    $owner = Start-RemountProbe owner $ProfilePath
    try {
        $output = $owner.StandardOutput.BaseStream
        if ((Read-ProbeFrame $output owner) -cne 'BOUND' -or $owner.HasExited) {
            throw 'expected a bound live owner'
        }
        Write-Host 'BOUND'
        Send-ProbeBytes $Pipe ('DETACH' + [char]10)
        $frame = Read-ProbeFrame $Pipe reattach 180000
        if ($frame -cnotmatch '\AREATTACHED ([A-Z]:) ([0-9]{1,10})\z' -or $Matches[1] -cne $Drive) {
            throw 'the fixture did not return on the original drive'
        }
        Write-Host $frame
        Send-ProbeBytes $owner.StandardInput.BaseStream R
        $stale = Read-ProbeFrame $output 'stale write check'
        if ($stale -ceq 'STALE WRITE SUCCEEDED') { throw 'STALE WRITE SUCCEEDED' }
        if ($stale -cne 'STALE WRITES REFUSED' -or $owner.HasExited) {
            throw 'missing stale write refusal from the live owner'
        }
        Write-Host $stale
        Invoke-RemountCheck busy $ProfilePath 'BUSY UNCHANGED'
        # Keep stdin open until the process signals. Code 1 alone could
        # also come from an ordinary failure, so require EOF with no frame.
        if ($owner.HasExited) { throw 'owner exited before the kill' }
        [ItoRemountOwner]::Terminate($owner.SafeHandle)
        if (!$owner.WaitForExit(10000) -or $owner.ExitCode -ne 1) { throw 'owner kill failed' }
        Read-ProbeFrame $output owner -End
        Write-Host 'OWNER KILLED'
    } finally {
        Close-RemountProbe $owner
    }
}

$session = [guid]::NewGuid().ToString('N')
$pipe = New-FixturePipe $session
try {
    Write-Host "pwsh -NoProfile -File tools/windows/remount.ps1 -Session $session"
    if (!$pipe.WaitForConnectionAsync().Wait(3600000)) { throw 'fixture connection timed out' }
    $hello = Read-ProbeFrame $pipe connection 10000
    if ($hello -cnotmatch '\ACONNECTED ([1-9][0-9]{0,9})\z' -or
        [uint32]$Matches[1] -ne [ItoRemountOwner]::Client($pipe.SafePipeHandle)) {
        throw 'unexpected fixture process'
    }
    Send-ProbeBytes $pipe ('START' + [char]10)
    $ready = Read-ProbeFrame $pipe setup 180000
    if ($ready -cnotmatch '\AREADY ([A-Z]:) ([0-9]{1,10})\z') { throw 'unexpected fixture drive' }
    Write-Host $ready
    $drive = $Matches[1]
    $profilePath = "$drive\ito-$([guid]::NewGuid().ToString('N'))"
    Test-RemountOwner $pipe $drive $profilePath
    Invoke-RemountCheck recover $profilePath 'RECOVERED TWICE'
    Send-ProbeBytes $pipe ('DONE' + [char]10)
    if ((Read-ProbeFrame $pipe cleanup 180000) -cne 'CLEAN') { throw 'unconfirmed VHDX cleanup' }
    Write-Host 'CLEAN'
} finally {
    $pipe.Dispose()
}
