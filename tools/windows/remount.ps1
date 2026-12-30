# Only the disk fixture runs elevated. The ordinary supervisor can advance
# three barriers, never choose a path, a command, a drive or a disk number.
#requires -Version 7.0
param([Parameter(Mandatory)][string]$Session)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ($Session -cnotmatch '\A[0-9a-f]{32}\z' -or !$IsWindows -or ![Environment]::Is64BitProcess) {
    throw 'expected a Windows x64 remount session'
}
$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'only the VHDX fixture requires an elevated terminal'
}
Import-Module "$env:SystemRoot\System32\WindowsPowerShell\v1.0\Modules\Storage\Storage.psd1"

# virtdisk.h and winioctl.h. Keep one nonpermanent VHDX handle across
# both attachments so a path replacement can never select a second disk.
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

public sealed class ItoRemountDisk : IDisposable {
    public const ulong Size = 256UL * 1024 * 1024;
    public readonly string Path;
    private readonly SafeFileHandle disk;
    private readonly FileId identity;
    private bool attached;

    [StructLayout(LayoutKind.Sequential)]
    struct StorageType { public uint Device; public Guid Vendor; }
    [StructLayout(LayoutKind.Sequential)]
    struct Version2 {
        public Guid Id;
        public ulong MaximumSize;
        public uint BlockSize, SectorSize, PhysicalSectorSize;
        public IntPtr Parent, Source;
        public uint OpenFlags;
        public StorageType ParentType, SourceType;
        public Guid Resiliency;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct CreateParameters { public uint Version; public Version2 Data; }
    [StructLayout(LayoutKind.Sequential)]
    struct FileId { public ulong Volume; public Guid Id; }
    [StructLayout(LayoutKind.Sequential)]
    struct Extent { public uint Disk; public long Offset, Length; }
    [StructLayout(LayoutKind.Sequential)]
    struct Extents { public uint Count; public Extent First; }

    [DllImport("virtdisk", CharSet=CharSet.Unicode, ExactSpelling=true)]
    static extern int CreateVirtualDisk(ref StorageType type, string name, uint access, IntPtr sd,
        uint flags, uint provider, ref CreateParameters args, IntPtr async, out SafeFileHandle disk);
    [DllImport("virtdisk")]
    static extern int AttachVirtualDisk(SafeFileHandle disk, IntPtr sd, uint flags, uint provider,
        IntPtr args, IntPtr async);
    [DllImport("virtdisk")]
    static extern int DetachVirtualDisk(SafeFileHandle disk, uint flags, uint provider);
    [DllImport("virtdisk", CharSet=CharSet.Unicode, ExactSpelling=true)]
    static extern int GetVirtualDiskPhysicalPath(SafeFileHandle disk, ref uint bytes, StringBuilder path);
    [DllImport("kernel32", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern SafeFileHandle CreateFile(string path, uint access, uint share, IntPtr sd,
        uint mode, uint flags, IntPtr template);
    [DllImport("kernel32", SetLastError=true)]
    static extern bool GetFileInformationByHandleEx(SafeFileHandle file, int kind, out FileId id, int size);
    [DllImport("kernel32", SetLastError=true)]
    static extern bool SetFileInformationByHandle(SafeFileHandle file, int kind, ref byte delete, int size);
    [DllImport("kernel32", SetLastError=true)]
    static extern bool DeviceIoControl(SafeFileHandle volume, uint code, IntPtr input, uint length,
        out Extents extents, int capacity, out int bytes, IntPtr async);
    [DllImport("kernel32", SetLastError=true)]
    static extern bool DeviceIoControl(SafeFileHandle volume, uint code, IntPtr input, uint length,
        IntPtr output, int capacity, out int bytes, IntPtr async);

    static void Check(int status) {
        if (status != 0) throw new Win32Exception(status);
    }
    static void Require(bool success) {
        if (!success) throw new Win32Exception(Marshal.GetLastWin32Error());
    }
    static FileId Identify(SafeFileHandle file) {
        FileId id;
        Require(GetFileInformationByHandleEx(file, 18, out id, Marshal.SizeOf<FileId>()));
        if (id.Volume == 0 || id.Id == Guid.Empty) throw new IOException("missing image identity");
        return id;
    }
    public ItoRemountDisk() {
        string home = Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData);
        if (!System.IO.Path.IsPathFullyQualified(home) ||
            (File.GetAttributes(home) & FileAttributes.ReparsePoint) != 0 ||
            new DriveInfo(home).DriveType != DriveType.Fixed ||
            new DriveInfo(home).DriveFormat != "NTFS") throw new IOException("expected local NTFS");
        Path = System.IO.Path.Combine(home, "ito-remount-" + Guid.NewGuid().ToString("N") + ".vhdx");
        var type = new StorageType { Device = 3, Vendor = new Guid("ec984aec-a0f9-47e9-901f-71415a66345b") };
        var args = new CreateParameters { Version = 2, Data = new Version2 { MaximumSize = Size } };
        Check(CreateVirtualDisk(ref type, Path, 0, IntPtr.Zero, 0, 0, ref args, IntPtr.Zero, out disk));
        try {
            using (var file = CreateFile(Path, 0x80, 7, IntPtr.Zero, 3, 0x200000, IntPtr.Zero)) {
                Require(!file.IsInvalid);
                identity = Identify(file);
            }
        } catch {
            disk.Dispose();
            throw;
        }
    }
    public void Attach() {
        // Let the system supply the attached device's default permissions.
        Check(AttachVirtualDisk(disk, IntPtr.Zero, 0x10, 0, IntPtr.Zero, IntPtr.Zero));
        attached = true;
    }
    public void Detach() {
        Check(DetachVirtualDisk(disk, 0, 0));
        attached = false;
    }
    public string PhysicalPath() {
        var name = new StringBuilder(256);
        uint bytes = (uint)name.Capacity * 2;
        Check(GetVirtualDiskPhysicalPath(disk, ref bytes, name));
        return name.ToString();
    }
    public void Dismount(char letter, uint number, long offset, long length) {
        // Check IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS on the very handle
        // used for FSCTL_DISMOUNT_VOLUME. A drive letter alone is unsafe.
        using (var volume = CreateFile(@"\\.\" + letter + ":", 0xC0000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero)) {
            Require(!volume.IsInvalid);
            Extents result;
            int used, size = Marshal.SizeOf<Extents>();
            Require(DeviceIoControl(volume, 0x560000, IntPtr.Zero, 0, out result, size, out used, IntPtr.Zero));
            if (used != size || result.Count != 1 || result.First.Disk != number ||
                result.First.Offset != offset || result.First.Length != length ||
                !String.Equals(PhysicalPath(), @"\\.\PhysicalDrive" + number, StringComparison.OrdinalIgnoreCase))
                throw new IOException("volume does not match temporary VHDX");
            Require(DeviceIoControl(volume, 0x90020, IntPtr.Zero, 0, IntPtr.Zero, 0, out used, IntPtr.Zero));
        }
    }
    private SafeFileHandle OpenForRemoval() {
        // The backing file can still be closing after the device disappears.
        var timer = System.Diagnostics.Stopwatch.StartNew();
        while (true) {
            var file = CreateFile(Path, 0x10080, 0, IntPtr.Zero, 3, 0x200000, IntPtr.Zero);
            if (!file.IsInvalid) return file;
            int error = Marshal.GetLastWin32Error();
            file.Dispose();
            if (error != 32 || timer.ElapsedMilliseconds >= 10000) throw new Win32Exception(error);
            System.Threading.Thread.Sleep(50);
        }
    }
    public void Dispose() {
        if (disk.IsClosed) return;
        try {
            if (attached) Detach();
        } finally {
            disk.Dispose();
        }
        // Exclusive open after detach. Delete by this same verified handle,
        // leaving an unrecognised or still-in-use file alone on any error.
        using (var file = OpenForRemoval()) {
            if (!identity.Equals(Identify(file))) throw new IOException("image replaced");
            byte remove = 1;
            Require(SetFileInformationByHandle(file, 4, ref remove, 1));
        }
    }
}
'@

function Wait-FixtureAttachment($Image, [bool]$Attached) {
    # Storage enumerates PnP changes independently of the virtual disk API.
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $mapping = Get-DiskImage -ImagePath $Image.Path
        if (@($mapping).Count -ne 1 -or $mapping.ImagePath -ne $Image.Path) { throw 'unexpected image' }
        if ($mapping.Attached -eq $Attached) { return }
        Start-Sleep -Milliseconds 100
    } while ($timer.ElapsedMilliseconds -lt 15000)
    throw 'VHDX attachment state timed out'
}

function Get-FixtureDisk($Image) {
    $path = $Image.PhysicalPath()
    if ($path -notmatch '^\\\\\.\\PhysicalDrive([0-9]+)$') { throw 'unexpected virtual device path' }
    $number = [uint32]$Matches[1]
    $mapping = Get-DiskImage -ImagePath $Image.Path
    $disk = Get-Disk -Number $number
    if (@($mapping).Count -ne 1 -or !$mapping.Attached -or $mapping.Number -ne $number -or
        $mapping.DevicePath -ne $path -or $mapping.ImagePath -ne $Image.Path -or
        @($disk).Count -ne 1 -or $disk.Number -ne $number -or $disk.BusType -ne 'File Backed Virtual' -or
        $disk.Size -ne [ItoRemountDisk]::Size -or $disk.IsSystem -or $disk.IsBoot -or
        $disk.IsOffline -or $disk.IsReadOnly -or $Image.PhysicalPath() -ne $path) {
        throw 'unexpected VHDX mapping'
    }
    return $disk
}

function Get-FixturePartition($Image, $Expected) {
    $disk = Get-FixtureDisk $Image
    $partition = Get-Partition -Disk $disk | Where-Object { $_.Guid -eq $Expected.Guid }
    if (!$Expected.Guid -or [guid]$Expected.Guid -eq [guid]::Empty -or @($partition).Count -ne 1 -or
        $partition.DiskNumber -ne $disk.Number -or $partition.Offset -ne $Expected.Offset -or
        $partition.Size -ne $Expected.Size -or $partition.IsBoot -or $partition.IsSystem -or
        $Image.PhysicalPath() -ne "\\.\PhysicalDrive$($partition.DiskNumber)") {
        throw 'unexpected VHDX partition'
    }
    return $partition
}

function New-FixturePartition($Image) {
    $disk = Get-FixtureDisk $Image
    if ($disk.PartitionStyle -ne 'RAW' -or $disk.NumberOfPartitions -ne 0) { throw 'expected empty VHDX' }
    Initialize-Disk -InputObject $disk -PartitionStyle GPT
    $disk = Get-FixtureDisk $Image
    if ($disk.PartitionStyle -ne 'GPT') { throw 'missing GPT' }
    $created = New-Partition -InputObject $disk -UseMaximumSize
    if (@($created).Count -ne 1 -or $created.DiskNumber -ne $disk.Number) { throw 'unexpected new partition' }
    $verified = Get-FixturePartition $Image $created
    Write-Host "Verified new VHDX disk $($verified.DiskNumber), partition $($verified.PartitionNumber)"
    Format-Volume -Partition $verified -FileSystem NTFS -Confirm:$false | Out-Null
    return $created
}

function Get-FixtureVolume($Image, $Original) {
    $partition = Get-FixturePartition $Image $Original
    if (!$partition.DriveLetter -or $partition.DriveLetter -eq [char]0) {
        Add-PartitionAccessPath -InputObject $partition -AssignDriveLetter
        $partition = Get-FixturePartition $Image $Original
    }
    $volume = Get-Volume -Partition $partition
    if (@($volume).Count -ne 1 -or $volume.FileSystemType -ne 'NTFS' -or
        $partition.DriveLetter -cnotmatch '^[A-Z]$' -or $partition.DriveLetter -ne $volume.DriveLetter) {
        throw 'missing NTFS fixture drive'
    }
    return $partition
}

function Send-FixtureFrame($Pipe, $Message) {
    $bytes = [Text.Encoding]::ASCII.GetBytes($Message + [char]10)
    if (!$Pipe.WriteAsync($bytes, 0, $bytes.Length).Wait(10000)) { throw 'supervisor unavailable' }
}

function Wait-FixtureFrame($Pipe, $Expected) {
    $bytes = [Text.Encoding]::ASCII.GetBytes($Expected + [char]10)
    $buffer = [byte[]]::new($bytes.Length)
    $timer = [Diagnostics.Stopwatch]::StartNew()
    for ($i = 0; $i -lt $buffer.Length;) {
        $read = $Pipe.ReadAsync($buffer, $i, $buffer.Length - $i)
        $left = 180000 - $timer.ElapsedMilliseconds
        if ($left -le 0 -or !$read.Wait([int]$left)) { throw 'supervisor timed out' }
        if (!$read.Result) { throw 'supervisor disconnected' }
        $i += $read.Result
    }
    if (![Linq.Enumerable]::SequenceEqual($bytes, $buffer)) { throw 'unexpected supervisor response' }
}

$pipe = [IO.Pipes.NamedPipeClientStream]::new('.', "ito-remount-$Session",
    [IO.Pipes.PipeDirection]::InOut, [IO.Pipes.PipeOptions]::Asynchronous,
    [Security.Principal.TokenImpersonationLevel]::Anonymous)
try {
    $pipe.Connect(10000)
    Send-FixtureFrame $pipe "CONNECTED $PID"
    Wait-FixtureFrame $pipe START
    $image = [ItoRemountDisk]::new()
    try {
        $image.Attach()
        Wait-FixtureAttachment $image $true
        $original = New-FixturePartition $image
        $part = Get-FixtureVolume $image $original
        Send-FixtureFrame $pipe "READY $($part.DriveLetter): $($part.DiskNumber)"
        Wait-FixtureFrame $pipe DETACH
        $part = Get-FixtureVolume $image $original
        $image.Dismount($part.DriveLetter, $part.DiskNumber, $part.Offset, $part.Size)
        $image.Detach()
        Wait-FixtureAttachment $image $false
        $image.Attach()
        Wait-FixtureAttachment $image $true
        $part = Get-FixtureVolume $image $original
        Send-FixtureFrame $pipe "REATTACHED $($part.DriveLetter): $($part.DiskNumber)"
        Wait-FixtureFrame $pipe DONE
    } finally {
        $image.Dispose()
    }
    Send-FixtureFrame $pipe CLEAN
    Write-Host 'Temporary VHDX detached and removed.'
} finally {
    $pipe.Dispose()
}
