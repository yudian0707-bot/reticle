# Sign the agent-browser installers with a code-signing certificate.
#
#   powershell -File installer\sign.ps1
#       -> uses (or creates) a self-signed code-signing cert "CN=agent-browser (self-signed)"
#          in Cert:\CurrentUser\My and signs dist\agent-browser-setup-*.exe
#
#   powershell -File installer\sign.ps1 -Pfx cert.pfx -PfxPass secret
#       -> uses an existing PFX (a bought / OSS-granted certificate)
#
#   powershell -File installer\sign.ps1 -Subject "CN=Your Name"   -> pick another cert from the store
#
# If you only have PEM/CRT + KEY:
#   openssl pkcs12 -export -in cert.crt -inkey cert.key -out cert.pfx -passout pass:secret
#   then pass it with -Pfx / -PfxPass.
param(
  [string]$Subject = 'CN=agent-browser (self-signed)',
  [string]$Pfx = '',
  [string]$PfxPass = '',
  [string[]]$Files = @()
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

function Find-SignTool {
  $cands = Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin' -Directory -ErrorAction SilentlyContinue |
    Sort-Object Name -Descending |
    ForEach-Object { Join-Path $_.FullName 'x64\signtool.exe' } |
    Where-Object { Test-Path $_ }
  if (-not $cands) { throw 'signtool.exe not found (install the Windows SDK signing tools)' }
  return $cands | Select-Object -First 1
}

$signTool = Find-SignTool

if (-not $Files) {
  $Files = @(
    (Get-ChildItem (Join-Path $root 'dist') -Filter 'agent-browser-setup-*.exe' -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })
    (Join-Path $root 'dist\agent-browser.exe')
  ) | Where-Object { $_ -and (Test-Path $_) }
}
if (-not $Files) { throw 'nothing to sign (build the installer first: installer\build.ps1)' }

if ($Pfx) {
  foreach ($f in $Files) {
    & $signTool sign /fd SHA256 /f $Pfx /p $PfxPass /d 'agent-browser' /du 'https://github.com/yudian0707-bot/agent-browser' $f
    if ($LASTEXITCODE) { throw "signing failed: $f" }
  }
} else {
  $cert = Get-ChildItem Cert:\CurrentUser\My -CodeSigningCert | Where-Object { $_.Subject -eq $Subject } |
    Sort-Object NotAfter -Descending | Select-Object -First 1
  if (-not $cert) {
    Write-Host "creating self-signed code-signing cert: $Subject"
    $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $Subject `
      -FriendlyName 'agent-browser self-signed code signing' `
      -KeyAlgorithm RSA -KeyLength 3072 -HashAlgorithm SHA256 `
      -KeyUsage DigitalSignature -CertStoreLocation Cert:\CurrentUser\My `
      -NotAfter (Get-Date).AddYears(3)
  }
  $thumb = $cert.Thumbprint
  Write-Host "cert: $($cert.Subject)  thumbprint=$thumb  notAfter=$($cert.NotAfter.ToString('yyyy-MM-dd'))"
  foreach ($f in $Files) {
    & $signTool sign /fd SHA256 /sha1 $thumb /d 'agent-browser' /du 'https://github.com/yudian0707-bot/agent-browser' $f
    if ($LASTEXITCODE) { throw "signing failed: $f" }
  }
  # keep the public half in the repo so users can choose to trust it
  $cer = Join-Path $PSScriptRoot 'agent-browser-codesign.cer'
  Export-Certificate -Cert $cert -FilePath $cer -Force | Out-Null
  Write-Host "public cert exported: $cer"
}

foreach ($f in $Files) {
  $sig = Get-AuthenticodeSignature -FilePath $f
  Write-Host ("  {0}  status={1}  signer={2}" -f (Split-Path $f -Leaf), $sig.Status, $sig.SignerCertificate.Subject)
}
