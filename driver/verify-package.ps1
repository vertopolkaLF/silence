param([Parameter(Mandatory=$true)][string]$Package)
# Do not package an unsigned development build, even if the local PC trusts
# test certificates. Check both catalog membership and kernel signing policy.
$ErrorActionPreference = 'Stop'
$dir = (Resolve-Path -LiteralPath $Package).Path
$cat = Join-Path $dir 'SilenceAudio.cat'
$cert = Get-AuthenticodeSignature -LiteralPath $cat
if ($cert.Status -ne 'Valid' -or $cert.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation(,|$)') {
    throw 'SilenceAudio requires a Microsoft-signed hardware catalog.'
}
$sdk = [Environment]::GetFolderPath('ProgramFilesX86') + '\Windows Kits\10'
$tool = (Get-ChildItem "$sdk\bin\*\x64\signtool.exe" | Sort-Object FullName -Descending | Select-Object -First 1).FullName
foreach ($item in @('SilenceAudio.inf','SilenceAudio.sys')) {
    & $tool verify /kp /c $cat (Join-Path $dir $item)
    if ($LASTEXITCODE) { throw "Kernel catalog verification failed for $item" }
}
