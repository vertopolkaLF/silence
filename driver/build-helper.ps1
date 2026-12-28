param([Parameter(Mandatory=$true)][string]$OutputDir)
$ErrorActionPreference = 'Stop'
$vc = (Get-ChildItem "$env:ProgramFiles\Microsoft Visual Studio\*\*\VC\Tools\MSVC\*\bin\Hostx64\x64\cl.exe" | Sort-Object FullName -Descending | Select-Object -First 1).Directory
$msvc = $vc.Parent.Parent.Parent.FullName
$sdk = [Environment]::GetFolderPath('ProgramFilesX86') + '\Windows Kits\10'
$v = (Get-ChildItem "$sdk\Include" -Directory | Sort-Object Name -Descending | Select-Object -First 1).Name
New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null
Push-Location $OutputDir
try {
    $options = @('/nologo','/O2','/GS','/guard:cf','/EHsc','/std:c++17','/MT','/DUNICODE','/D_UNICODE','/W4',
        "/I$msvc\include", "/I$sdk\Include\$v\shared", "/I$sdk\Include\$v\um", "/I$sdk\Include\$v\ucrt",
        "$PSScriptRoot\setup.cpp",'/Fe:SilenceAudioSetup.exe','/link','/subsystem:windows','/guard:cf','/dynamicbase','/nxcompat',
        "/libpath:$msvc\lib\x64", "/libpath:$sdk\Lib\$v\um\x64", "/libpath:$sdk\Lib\$v\ucrt\x64",'setupapi.lib','newdev.lib')
    & "$vc\cl.exe" @options
    if ($LASTEXITCODE) {throw 'Driver setup helper failed to build'}
} finally { Pop-Location }
