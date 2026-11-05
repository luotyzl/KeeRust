<#
Signs the Windows release build with a local self-signed code-signing certificate.
The certificate is created on first run (CurrentUser\My) and reused afterwards.

  powershell -File scripts/sign-win.ps1          # sign target\release\keerust.exe
  powershell -File scripts/sign-win.ps1 -Trust   # once, as admin: trust the cert on this machine

The certificate is only valid for code signing, so trusting it can't be abused
for things like HTTPS interception. It only makes the exe trusted on this machine.
#>
param([switch]$Trust)

$ErrorActionPreference = 'Stop'
$subject = 'CN=KeeRust Local Code Signing'
$exe = Join-Path $PSScriptRoot '..\src-tauri\target\release\keerust.exe'

$cert = Get-ChildItem Cert:\CurrentUser\My -CodeSigningCert |
    Where-Object { $_.Subject -eq $subject -and $_.NotAfter -gt (Get-Date) } |
    Sort-Object NotAfter -Descending | Select-Object -First 1

if (-not $cert) {
    $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $subject `
        -CertStoreLocation Cert:\CurrentUser\My -KeyAlgorithm RSA -KeyLength 3072 `
        -HashAlgorithm SHA256 -NotAfter (Get-Date).AddYears(10)
    Write-Host "Created code-signing certificate $($cert.Thumbprint)"
}

if ($Trust) {
    $cer = Join-Path $env:TEMP 'keerust-local.cer'
    Export-Certificate -Cert $cert -FilePath $cer | Out-Null
    foreach ($store in 'Root', 'TrustedPublisher') {
        Import-Certificate -FilePath $cer -CertStoreLocation "Cert:\LocalMachine\$store" | Out-Null
    }
    Remove-Item $cer
    Write-Host 'Certificate is now trusted on this machine.'
    return
}

$signtool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" -ErrorAction SilentlyContinue |
    Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
if (-not $signtool) { throw 'signtool.exe not found - install the Windows SDK.' }
if (-not (Test-Path $exe)) { throw "Build output not found: $exe" }

& $signtool sign /sha1 $cert.Thumbprint /s My /fd SHA256 /d KeeRust $exe
if ($LASTEXITCODE -ne 0) { throw "signtool failed with exit code $LASTEXITCODE" }

$status = (Get-AuthenticodeSignature $exe).Status
if ($status -eq 'Valid') {
    Write-Host 'Signed and trusted.'
} else {
    Write-Warning "Signed, but this machine doesn't trust the certificate yet ($status). Run once as admin: powershell -File scripts/sign-win.ps1 -Trust"
}
