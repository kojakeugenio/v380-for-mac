param(
    [Parameter(Mandatory)][string]$Directory,
    [Parameter(Mandatory)][ValidateNotNullOrEmpty()][string]$Publisher
)

$ErrorActionPreference = 'Stop'
$exe = Join-Path $Directory 'V380Viewer.exe'
$signature = Get-AuthenticodeSignature -LiteralPath $exe
if ($signature.Status -ne 'Valid' -or $signature.SignatureType -ne 'Authenticode') {
    throw "Expected a trusted embedded Authenticode signature. Status $($signature.Status)"
}
if (!$signature.TimeStamperCertificate) { throw 'Missing trusted timestamp' }
$name = $signature.SignerCertificate.GetNameInfo(
    [System.Security.Cryptography.X509Certificates.X509NameType]::SimpleName, $false)
if ($name -ne $Publisher) { throw 'Unexpected signing publisher' }

$hash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash.ToLowerInvariant()
Set-Content -LiteralPath (Join-Path $Directory 'SHA256SUMS.txt') -Encoding ASCII -Value "$hash  V380Viewer.exe"
