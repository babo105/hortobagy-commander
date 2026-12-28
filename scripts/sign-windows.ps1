# Signs Windows programs with Azure Artifact Signing (Authenticode) and checks the result. Used by the release build.
#   sign-windows.ps1 -Path target/release/hc.exe, target/release/hc-gui.exe
# SIGNING_ENDPOINT, SIGNING_ACCOUNT and SIGNING_PROFILE name the certificate profile. The signing library signs in as
# the Entra ID application of AZURE_TENANT_ID, AZURE_CLIENT_ID and AZURE_CLIENT_SECRET. See docs/signing.md.
param([Parameter(Mandatory)][string[]]$Path)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

foreach ($name in 'SIGNING_ENDPOINT', 'SIGNING_ACCOUNT', 'SIGNING_PROFILE', 'AZURE_TENANT_ID', 'AZURE_CLIENT_ID',
  'AZURE_CLIENT_SECRET', 'RUNNER_TEMP') {
  if (-not [Environment]::GetEnvironmentVariable($name)) { throw "$name is not set" }
}

# Microsoft's SignTool and the Artifact Signing library, from NuGet; raise the version and the SHA-256 together.
$packages = @(
  @{ Id = 'microsoft.windows.sdk.buildtools'; Version = '10.0.28000.2957'; Sha256 = 'b7163fc6f636172726d0985963e4f7f11c41afe1c7fdfe78f8051877360ed696' },
  @{ Id = 'microsoft.artifactsigning.client'; Version = '1.0.151'; Sha256 = '35375a4bc4e1102da729fc3d8d9925f774c3baae6b8b7ff6398d948ca9ab0d8a' }
)
$root = Join-Path $env:RUNNER_TEMP 'signing'
New-Item -ItemType Directory -Force -Path $root | Out-Null
foreach ($p in $packages) {
  $file = "$($p.Id).$($p.Version).nupkg"
  $nupkg = Join-Path $root $file
  Invoke-WebRequest -Uri "https://api.nuget.org/v3-flatcontainer/$($p.Id)/$($p.Version)/$file" -OutFile $nupkg
  $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $nupkg).Hash
  if ($hash -ne $p.Sha256) { throw "${file}: SHA-256 $hash, expected $($p.Sha256)" }
  [System.IO.Compression.ZipFile]::ExtractToDirectory($nupkg, (Join-Path $root $p.Id), $true)
}
$signtool = Join-Path $root 'microsoft.windows.sdk.buildtools/bin/10.0.28000.0/x64/signtool.exe'
$dlib = Join-Path $root 'microsoft.artifactsigning.client/bin/x64/Azure.CodeSigning.Dlib.dll'
foreach ($file in $signtool, $dlib) {
  if (-not (Test-Path -LiteralPath $file)) { throw "$file is missing from its package" }
}

# Only the credentials in the environment count, not whatever else the machine is signed in with.
$metadata = Join-Path $root 'metadata.json'
[ordered]@{
  Endpoint               = $env:SIGNING_ENDPOINT
  CodeSigningAccountName = $env:SIGNING_ACCOUNT
  CertificateProfileName = $env:SIGNING_PROFILE
  ExcludeCredentials     = @('ManagedIdentityCredential', 'WorkloadIdentityCredential', 'SharedTokenCacheCredential',
    'VisualStudioCredential', 'VisualStudioCodeCredential', 'AzureCliCredential', 'AzurePowerShellCredential',
    'AzureDeveloperCliCredential', 'InteractiveBrowserCredential')
} | ConvertTo-Json | Set-Content -LiteralPath $metadata -Encoding utf8NoBOM

# The certificates live for three days; the timestamp keeps the signature valid after that.
& $signtool sign /v /fd SHA256 /tr http://timestamp.acs.microsoft.com /td SHA256 /d 'Hortobagy Commander' `
  /dlib $dlib /dmdf $metadata $Path
if ($LASTEXITCODE -ne 0) { throw "SignTool failed ($LASTEXITCODE)" }

foreach ($file in $Path) {
  $sig = Get-AuthenticodeSignature -LiteralPath $file
  if ($sig.Status -ne 'Valid') { throw "${file}: $($sig.Status), $($sig.StatusMessage)" }
  if ($sig.SignerCertificate.Subject -notmatch 'iLocking') { throw "${file}: signed by $($sig.SignerCertificate.Subject)" }
  if (-not $sig.TimeStamperCertificate) { throw "${file}: no timestamp" }
  Write-Output "${file}: signed by $($sig.SignerCertificate.Subject)"
}
