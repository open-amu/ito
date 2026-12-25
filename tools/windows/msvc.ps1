# Run in each native step so VS keeps ownership of PATH, INCLUDE and LIB.
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs = & $vswhere -latest -products '*' -property installationPath -requires `
    Microsoft.VisualStudio.Component.VC.Tools.x86.x64 Microsoft.VisualStudio.Component.VC.CMake.Project
if ($LASTEXITCODE -ne 0 -or !$vs) {
    throw 'Install the x64 MSVC toolset and Visual Studio CMake tools'
}
Import-Module (Join-Path $vs 'Common7\Tools\Microsoft.VisualStudio.DevShell.dll')
Enter-VsDevShell -VsInstallPath $vs -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64' | Out-Null
$ninja = Join-Path $vs 'Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja'
if (!(Test-Path -LiteralPath (Join-Path $ninja 'ninja.exe') -PathType Leaf)) {
    throw 'Missing Visual Studio Ninja'
}
$env:PATH = "$ninja;$env:PATH"
# Ninja parses the compiler's /showIncludes prefix for the header audit.
$env:VSLANG = '1033'
$env:PYTHON3 = (Get-Command python.exe -CommandType Application | Select-Object -First 1).Source
