# Build an unsigned driver. This never installs a device.
$ErrorActionPreference='Stop'
$root = Join-Path (Split-Path $PSScriptRoot) 'target\silence-driver'
$rev = 'bc620750290b6bd463a8168ade5e54255ab9cac7'
$v = '10.0.26100.0'
$wdk = "$root\wdk\c"
$sdk = [Environment]::GetFolderPath('ProgramFilesX86') + "\Windows Kits\10\Include\$v"
$bin = (Get-ChildItem "$env:ProgramFiles\Microsoft Visual Studio\*\*\VC\Tools\MSVC\*\bin\Hostx64\x64\cl.exe" | Sort-Object FullName -Descending | Select-Object -First 1).Directory
function Invoke-DriverTool($exe, [string[]] $parameters) {
    & $exe @parameters
    if ($LASTEXITCODE) { throw "$exe failed ($LASTEXITCODE)" }
}
New-Item -ItemType Directory -Path "$root\obj","$root\package" -Force | Out-Null
if (!(Test-Path "$wdk\Lib\$v\km\x64\portcls.lib")) {
    $url='https://api.nuget.org/v3-flatcontainer/microsoft.windows.wdk.x64/10.0.26100.6584/microsoft.windows.wdk.x64.10.0.26100.6584.nupkg'
    Invoke-DriverTool curl.exe @('-fsSL',$url,'-o',"$root\wdk.zip")
    if ((Get-FileHash "$root\wdk.zip").Hash -ne 'C393D03DFB640B5C92F546B32F6770EF68CD3AAF691956E7D66D8E2C28A1B55E') {throw 'Unexpected WDK digest'}
    Expand-Archive -LiteralPath "$root\wdk.zip" -DestinationPath "$root\wdk" -Force
}
if (!(Test-Path "$root\ms\.git")) {
    Invoke-DriverTool git @('init',"$root\ms")
    Invoke-DriverTool git @('-C',"$root\ms",'fetch','--depth=1','https://github.com/microsoft/Windows-driver-samples.git',$rev)
}
# Always patch a pristine archive, never an existing checkout.
Invoke-DriverTool git @('-C',"$root\ms",'archive','--format=tar','-o',"$root\base.tar",$rev,'audio/simpleaudiosample/Source')
Invoke-DriverTool tar.exe @('-xf',"$root\base.tar",'-C',$root)
Push-Location (Split-Path $PSScriptRoot)
try {
    Invoke-DriverTool git @('apply','--no-index','--directory=target/silence-driver',"$PSScriptRoot\render-only.patch")
} finally { Pop-Location }
$src = "$root\audio\simpleaudiosample\Source"
if (Select-String -Path "$src\Main\minwavertstream.cpp","$src\Filters\minipairs.h" -Pattern 'm_SaveData|m_ToneGenerator|g_CaptureEndpoints' -Quiet) {
    throw 'The render-only driver patch was not applied'
}
$flags = @('/nologo','/c','/kernel','/O2','/GS','/guard:cf','/GR-','/Zl','/Zp8','/W3','/std:c++17','/Zi',
    '/D_AMD64_','/DAMD64','/D_WIN64','/D_WIN32','/DUNICODE','/D_UNICODE',
    '/D_WIN32_WINNT=0x0A00','/DNTDDI_VERSION=0x0A00000B','/D_USE_WAVERT_','/D_NEW_DELETE_OPERATORS_',
    '/D_USE_IPortClsRuntimePower','/DPC_IMPLEMENTATION','/DDEBUG_LEVEL=DEBUGLVL_TERSE',
    '/DKMDF_VERSION_MAJOR=1','/DKMDF_VERSION_MINOR=33',
    "/I$wdk\Include\$v\km","/I$wdk\Include\$v\km\crt","/I$wdk\Include\wdf\kmdf\1.33",
    "/I$sdk\shared","/I$sdk\ucrt","/I$src\Inc","/I$src\Filters","/I$src\Utilities","/I$src\Main")
$units = 'Main\adapter','Main\common','Main\basetopo','Main\mintopo','Main\minwavert','Main\minwavertstream','Main\NewDelete','Filters\speakertopo','Utilities\hw','Utilities\kshelper'
Push-Location "$root\obj"
try {
    Invoke-DriverTool "$bin\cl.exe" ($flags + @($units | ForEach-Object { "$src\$_.cpp" }))
    $link = @('/nologo','/driver','/kernel','/subsystem:native','/entry:FxDriverEntry','/nodefaultlib','/machine:x64','/dynamicbase','/nxcompat','/guard:cf','/integritycheck','/opt:ref','/opt:icf',
        '/debug:full','/pdbaltpath:%_PDB%',"/pdb:$root\SilenceAudio.pdb","/out:$root\package\SilenceAudio.sys","/libpath:$wdk\Lib\$v\km\x64","/libpath:$wdk\Lib\wdf\kmdf\x64\1.33",
        'wdfldr.lib','wdfdriverentry.lib','portcls.lib','stdunk.lib','libcntpr.lib','ntoskrnl.lib','hal.lib','wmilib.lib','BufferOverflowFastFailK.lib')
    Invoke-DriverTool "$bin\link.exe" ($link + @($units | ForEach-Object { (Split-Path $_ -Leaf) + '.obj' }))
} finally { Pop-Location }
Copy-Item "$PSScriptRoot\SilenceAudio.inf" "$root\package" -Force
Invoke-DriverTool "$wdk\tools\$v\x64\infverif.exe" @('/w',"$root\package\SilenceAudio.inf")
Invoke-DriverTool "$wdk\bin\$v\x86\Inf2Cat.exe" @("/driver:$root\package",'/os:10_CO_X64,10_NI_X64,10_GE_X64')
Push-Location $root
try {
    Invoke-DriverTool makecab.exe @('/F',"$PSScriptRoot\package.ddf")
} finally { Pop-Location }
Write-Output "Unsigned package in $root\package"
