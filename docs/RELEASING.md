# Signed Windows releases

[Back to the README](../README.md)

Local Cargo builds are unsigned. To publish a new Windows version, configure these settings once.

1. Create a [Microsoft Artifact Signing](https://github.com/Azure/artifact-signing-action) account and a **Public Trust** certificate profile after identity validation. The verified publisher name will be public on the executable.
2. Create the GitHub Actions environment `windows-release`. Restrict deployments to the `main` branch and configure a required reviewer where available.
3. Configure an Azure app registration with a GitHub Actions federated credential for this repository and environment. Use issuer `https://token.actions.githubusercontent.com`, audience `api://AzureADTokenExchange` and subject `repo:<owner>/<repository>:environment:windows-release`. Grant its service principal **Artifact Signing Certificate Profile Signer** on the profile.
4. In that GitHub environment, add secrets `AZURE_CLIENT_ID`, `AZURE_TENANT_ID` and `AZURE_SUBSCRIPTION_ID`. Set variables `SIGNING_ENDPOINT` (regional service URL), `SIGNING_ACCOUNT` (account name), `SIGNING_PROFILE` (profile name) and `SIGNING_PUBLISHER` (certificate subject common name). No signing key or Azure password goes in Git.

Keep the versions in `Cargo.toml`, `Cargo.lock` and `assets/app.rc` aligned. From GitHub Actions, run **Publish signed Windows release** on `main` for a new version. The workflow creates a new tag such as `v1.6.0` and publishes `V380Viewer.exe` and `SHA256SUMS.txt` together after signature, timestamp and publisher checks. It skips existing tags and leaves previous releases unchanged.

To check a download, save both assets from the same release in one folder and open PowerShell there.

```powershell
$sig = Get-AuthenticodeSignature .\V380Viewer.exe
if ($sig.Status -ne 'Valid') { throw 'Invalid signature' }
$sig.SignerCertificate.Subject
$hash = (Get-FileHash .\V380Viewer.exe -Algorithm SHA256).Hash
if ((Get-Content .\SHA256SUMS.txt -Raw).Trim() -ne "$hash  V380Viewer.exe") { throw 'Checksum mismatch' }
```

Confirm the displayed publisher matches the one you expect before running the app.
