# Signing the releases

The Release workflow signs the programs when the repository's settings below exist. Without them it publishes unsigned
programs; if they exist but signing fails, the release stops. Pull requests are never signed.

Set them under Settings, Secrets and variables, Actions. The variables are only names and IDs: knowing them does not let
anyone sign. Anyone who can change workflows on a branch can use the secrets.

## Windows: Azure Artifact Signing

iLocking Kft. signs `hc.exe` and `hc-gui.exe`, so Windows shows it as the publisher.

| Name | Kind | Value |
|---|---|---|
| `ARTIFACT_SIGNING_ENDPOINT` | variable | address of the signing account's region, such as `https://neu.codesigning.azure.net` |
| `ARTIFACT_SIGNING_ACCOUNT` | variable | name of the signing account; turns signing on |
| `ARTIFACT_SIGNING_PROFILE` | variable | name of the Public Trust certificate profile |
| `AZURE_SIGNING_TENANT_ID` | variable | Directory (tenant) ID |
| `AZURE_SIGNING_CLIENT_ID` | variable | Application (client) ID of this project's own Entra ID application |

The application needs the role Artifact Signing Certificate Profile Signer on the signing account or the profile, and
nothing else. Give this project an application of its own, so that its access can be withdrawn separately.

There is no password: the application trusts the jobs of this repository that run in the GitHub environment `signing`. A
fork is another repository, so its token has another subject and Azure refuses it. Add this under Certificates &
secrets, Federated credentials, with the scenario Other issuer:

| Field | Value |
|---|---|
| Issuer | `https://token.actions.githubusercontent.com` |
| Subject | `repo:babo105@22003328/hortobagy-commander@1514858818:environment:signing` |
| Audience | `api://AzureADTokenExchange` |

The numbers are the IDs of the owner and the repository. The subject must match exactly; the signing step prints the one
it uses. No other credential should remain there.

**The environment is what keeps others out.** Its subject does not name the branch, so set this under Settings,
Environments, `signing`:

- Deployment branches and tags: Selected branches and tags, with `main` as the only one. Therefore signed releases start
  with Run workflow on `main`, not with a tag.
- Required reviewers: the maintainer. Every release then waits for an approval before it signs. Leave Prevent self-review
  off if the same person starts releases.
- Allow administrators to bypass configured protection rules: off.

On GitHub's free plan these rules exist for public repositories only.

The programs are signed in a job that compiles nothing (`windows-sign` in `build.yml`), so code that runs during
compilation, such as the build script of a library, never sees a token.

`scripts/sign-windows.ps1` signs, adds a timestamp and checks the result. To check a downloaded program:

    Get-AuthenticodeSignature .\hc.exe | Format-List Status, SignerCertificate, TimeStamperCertificate

SmartScreen can still warn about a new file until it has been downloaded often enough, but names the publisher.

## Mac: Developer ID and notarization

This needs a membership in the Apple Developer Program (99 USD a year). The programs carry the member's name.

The Mac programs are still signed in the job that compiles them. Before the settings below are made, move signing to a job
of its own in the environment `signing`, like that of Windows, and keep the secrets in that environment.

| Name | Kind | Value |
|---|---|---|
| `APPLE_CERTIFICATE` | secret | the Developer ID Application certificate with its key: a .p12 file in base64 |
| `APPLE_CERTIFICATE_PASSWORD` | secret | password of the .p12 file |
| `APPLE_API_KEY` | secret | text of an App Store Connect API key (.p8), for notarization |
| `APPLE_API_KEY_ID` | variable | ID of that key; turns signing on |
| `APPLE_API_ISSUER_ID` | variable | issuer ID shown above the team keys |

The certificate can be made without a Mac, with OpenSSL. Only the Account Holder can create it:

    openssl req -new -newkey rsa:2048 -nodes -keyout hc.key -out hc.csr -subj "/CN=Hortobagy Commander"

Upload `hc.csr` on developer.apple.com under Certificates, Developer ID Application (G2). Download the certificate and
Apple's intermediate certificate, Developer ID G2, from apple.com/certificateauthority. Then:

    openssl x509 -inform der -in developerID_application.cer -out hc.pem
    openssl x509 -inform der -in DeveloperIDG2CA.cer -out g2.pem
    openssl pkcs12 -export -legacy -inkey hc.key -in hc.pem -certfile g2.pem -out hc.p12
    openssl base64 -A -in hc.p12 -out hc.p12.txt

`APPLE_CERTIFICATE` is the content of `hc.p12.txt`. Keep `hc.key` and `hc.p12` somewhere safe and out of the
repository.

`scripts/sign-mac.sh` signs `hc` and the application with the hardened runtime, waits for Apple's notarization and
staples the ticket to the application. A bare program can't carry a ticket, so the first start of `hc` needs a network
connection. The hardened runtime forbids generating machine code: a just-in-time compiler would need an entitlement.
