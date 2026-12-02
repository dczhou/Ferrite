# SignPath Code Signing Integration

This document describes how Ferrite uses SignPath for Windows code signing.

## Overview

Ferrite uses [SignPath](https://signpath.io/) for code signing Windows artifacts. SignPath provides free code signing for open source projects, which helps:

- Prevent Windows Defender false positives (e.g., `Trojan:Win32/Bearfoos.B!ml`)
- Establish trust with users downloading the application
- Comply with Windows SmartScreen requirements

## Architecture

```
┌─────────────────────┐
│   GitHub Actions    │
│   (build-windows)   │
└──────────┬──────────┘
           │
           ▼
┌─────────────────────┐
│  Unsigned Artifacts │
│  - ferrite.exe      │
│  - MSI installer    │
│  - Inno Setup exe   │
│  - Portable zip     │
│  - PortableApps PAF │
└──────────┬──────────┘
           │
           ▼
┌─────────────────────┐
│   SignPath Action   │
│   (sign-windows)    │
└──────────┬──────────┘
           │
           ▼
┌─────────────────────┐
│  SignPath Service   │
│  (code signing)     │
└──────────┬──────────┘
           │
           ▼
┌─────────────────────┐
│   Signed Artifacts  │
│  - ferrite.exe ✓    │
│  - MSI installer ✓  │
│  - Inno Setup exe ✓ │
│  - Portable zip ✓   │
│  - PortableApps ✓   │
└──────────┬──────────┘
           │
           ▼
┌─────────────────────┐
│   GitHub Release    │
└─────────────────────┘
```

## Configuration Files

### Artifact Configuration

Location: `.signpath/artifact-configuration.xml`

Defines the structure of artifacts to sign:

```xml
<artifact-configuration xmlns="http://signpath.io/artifact-configuration/v1">
  <zip-file>
    <zip-file path="ferrite-portable-windows-x64.zip">
      <pe-file path="ferrite.exe" />
    </zip-file>
    <msi-file path="ferrite-windows-x64.msi">
      <authenticode-sign />
    </msi-file>
    <pe-file path="ferrite-windows-x64-setup.exe">
      <authenticode-sign />
    </pe-file>
    <pe-file path="ferrite-portableapps.paf.exe">
      <authenticode-sign />
    </pe-file>
  </zip-file>
</artifact-configuration>
```

### GitHub Workflow

Location: `.github/workflows/release.yml`

The workflow:
1. Builds Windows artifacts (`build-windows` job)
2. Signs artifacts via SignPath (`sign-windows` job)
3. Creates release with signed artifacts (`release` job)

## Required Secrets

Add these secrets to your GitHub repository:

| Secret | Description |
|--------|-------------|
| `SIGNPATH_API_TOKEN` | API token from SignPath dashboard (user with submitter permissions) |
| `SIGNPATH_ORGANIZATION_ID` | Your SignPath organization ID |

Signing is optional. The release workflow reads a repository **variable**
named `SIGNPATH_ENABLED`:

- unset / any value other than `true`: the `sign-windows` job is skipped and
  the unsigned Windows artifacts from `build-windows` are published instead;
- `true`: SignPath signs the Windows artifacts before the release is created.

The project slug and signing policy default to `Ferrite` and
`release-signing`, and the artifact configuration defaults to `release`.
Override them with the optional repository variables `SIGNPATH_PROJECT_SLUG`,
`SIGNPATH_SIGNING_POLICY_SLUG`, and `SIGNPATH_ARTIFACT_CONFIGURATION_SLUG` if
your SignPath project uses different names.

> **Fork note:** the upstream SignPath organization and GitHub App installation
> belong to `OlaProeis/Ferrite`. A fork cannot reuse the upstream
> `SIGNPATH_API_TOKEN`; it needs its own SignPath project, GitHub App
> installation, and trusted-build link. Until that exists, use the unsigned
> Windows workflow described below.

## Current Status (2026-12-02)

### Self-signed signing is active (v0.3.5+)

SignPath Foundation approval is still pending, so the release workflow signs
the Windows artifacts itself with a **self-signed** certificate:

| Item | Value |
|------|-------|
| Subject | `CN=Ferrite Open Source, O=Ferrite, C=CN` |
| Algorithm | RSA-3072 / SHA-256 |
| Validity | 2026-12-02 → 2036-11-29 |
| SHA-256 fingerprint | `70:0C:C2:E4:42:EE:2E:A9:3C:7F:C4:84:D1:00:89:00:E0:D4:0B:C3:D4:75:EA:2A:FB:66:82:0A:05:E6:B5:27` |
| Public cert in repo | `assets/windows/ferrite-code-signing.cer` (also attached to each release) |
| Secrets | `WINDOWS_SIGNING_PFX_BASE64`, `WINDOWS_SIGNING_PFX_PASSWORD` |

`build-windows` signs `target\release\ferrite.exe` **before** the portable ZIP
is created, then signs the MSI, the Inno Setup installer, and the PAF package,
and finally fails the job if any artifact has no signer. Timestamps come from
`http://timestamp.digicert.com` so signatures stay verifiable after expiry.

The private key lives only in the repository secret and in the maintainer's
`~/.config/ferrite-signing/` directory (mode 0600); it is never committed.

A self-signed certificate does **not** establish SmartScreen reputation —
Windows keeps showing "Unknown publisher" until the `.cer` is imported into
*Trusted Root Certification Authorities* (or Microsoft picks up reputation for
a publicly trusted certificate). What it does provide is a verifiable
signature, an unmodified-binary guarantee, and a stable thumbprint that package
managers and users can pin.

When SignPath Foundation is approved, set `SIGNPATH_ENABLED=true` and the
trusted certificate replaces the self-signed one; the self-signed steps become
redundant but keep working (artifacts would be dual-signed, last signature
wins on Windows).

Verify a downloaded artifact without Windows (needs `osslsigncode`):

```bash
osslsigncode verify -in ferrite-windows-x64-setup.exe
# expected: digests match, RFC3161 timestamp chains to DigiCert Trusted Root G4,
# and the chain check only fails on "self-signed certificate"

# add the Ferrite certificate to the trust bundle to see the chain pass:
cat /etc/ssl/certs/ca-certificates.crt ferrite-code-signing.pem > /tmp/ca.crt
osslsigncode verify -in ferrite-windows-x64-setup.exe -CAfile /tmp/ca.crt
# expected: "Signature verification: ok" / "Succeeded"
```

The `release` job checks out the repository before uploading, because the
certificate asset lives in `assets/windows/` rather than in a downloaded
workflow artifact (v0.3.5 had to have it attached by hand).

### SignPath FreeTrial details

The `dczhou/Ferrite` SignPath organization is set up, but it is still on the
**FreeTrial** subscription:

| Item | Value |
|------|-------|
| Organization | `dczhou` (`5180a6f6-657b-4a3f-99e2-e0c95f0bb3ee`) |
| Project | `Ferrite` (status `Valid`) |
| Artifact configuration | `release` (default; portable ZIP, MSI, Inno Setup, PAF) |
| Signing policy | `release-signing` (purpose `ReleaseSigning`) |
| Certificate | `Decheng_Zhou`, self-signed, valid until 2030-12-01 |
| Submitter | `dczhou` |

A manual signing request (`1d5304ca-345d-4706-8806-f0310d7c72da`) completed
successfully and all four Windows artifacts contain an Authenticode signature.
Because the trial certificate is self-signed, signature-chain verification
fails with `self-signed certificate` and Windows still reports an unknown
publisher. These test-signed binaries are therefore **not** published as
trusted release assets.

The FreeTrial subscription disables the features that CI signing depends on:

- `TrustedBuildSystems` — cannot add the predefined GitHub.com build system or
  link it to the project;
- `SigningRequestOrigin` — a request cannot carry repository/build metadata;
- `DisableMalwareScanning` — the policy must keep malware scanning enabled.

Consequently `sign-windows` cannot run until the organization is upgraded to
the free SignPath Foundation OSS subscription and a trusted release
certificate is issued. The repository-side configuration is complete and only
needs the secrets/variables below once that approval arrives.

## Unsigned Windows Build

`.github/workflows/windows-unsigned.yml` is a manual GitHub Actions workflow. It
builds the portable ZIP, MSI, Inno Setup installer, and PortableApps package
without SignPath, then attaches them to an existing release:

1. Open **Actions → Windows Unsigned Build → Run workflow**.
2. Enter the existing release tag (for example `v0.3.2`).
3. Keep **Attach the built artifacts to the GitHub release** enabled.

The resulting binaries are not Authenticode-signed, so Windows SmartScreen will
show an "unknown publisher" warning. Do not present them as signed builds.

## Fork Setup (Repository Side)

Once the SignPath Foundation application is approved and the fork's SignPath
project is configured:

1. Create a repository variable `SIGNPATH_ENABLED` with value `true`
   (**Settings → Secrets and variables → Actions → Variables**).
2. Add `SIGNPATH_API_TOKEN` and `SIGNPATH_ORGANIZATION_ID` as repository
   secrets (**Settings → Secrets and variables → Actions → Secrets**).
3. If the SignPath project/policy is not named `Ferrite` /
   `release-signing`, add `SIGNPATH_PROJECT_SLUG` and
   `SIGNPATH_SIGNING_POLICY_SLUG` variables. Add
   `SIGNPATH_ARTIFACT_CONFIGURATION_SLUG` if the configuration is not named
   `release`.
4. Install the SignPath GitHub App on the fork and link
   `dczhou/Ferrite` to the trusted build system.
5. Run the release workflow on a tag and verify the artifacts show a valid
   Authenticode signature (`Get-AuthenticodeSignature` in PowerShell).

The account-side steps (application, legal acceptance, MFA, API token creation,
and production-certificate review) must be completed by the repository owner;
they cannot be performed by a coding agent on the owner's behalf.

### Configure from the GitHub CLI

After SignPath provides the organization ID and a submitter API token, the
repository side can be configured with:

```bash
gh variable set SIGNPATH_ENABLED --body true -R dczhou/Ferrite
gh secret set SIGNPATH_ORGANIZATION_ID -R dczhou/Ferrite
gh secret set SIGNPATH_API_TOKEN -R dczhou/Ferrite
```

`gh secret set` reads the value from a prompt or standard input, so the token
does not need to appear in shell history. Add the two optional slug variables
only if the SignPath project/policy names differ from the defaults:

```bash
gh variable set SIGNPATH_PROJECT_SLUG --body your-project -R dczhou/Ferrite
gh variable set SIGNPATH_SIGNING_POLICY_SLUG --body release-signing -R dczhou/Ferrite
gh variable set SIGNPATH_ARTIFACT_CONFIGURATION_SLUG --body release -R dczhou/Ferrite
```

## SignPath Dashboard Setup

### 0. Apply to SignPath Foundation (owner only)

Apply at [signpath.org](https://signpath.org/) (the application button links to
the SignPath Foundation form). The project must be a public, maintained
open-source project under an OSI-approved license, with no proprietary
components or commercial dual-licensing. Ferrite is MIT-licensed and meets the
source-availability requirements, but SignPath reviews the actual released
packages and the project's maintenance record.

This step needs the repository owner's identity, email, and acceptance of
SignPath's terms. It cannot be completed by a coding agent. Approval and the
production-certificate review can take several days; the self-signed test
certificate is available immediately after the project is created.

For a fork, apply with the fork's repository URL and explain the relationship to
the upstream project. Do not reuse the upstream organization's token without
SignPath's confirmation that the fork is covered.

### 1. Organization Setup

1. Sign in at https://app.signpath.io with the GitHub account that owns
   `dczhou/Ferrite`.
2. Apply at https://signpath.org/apply and wait for the OSS subscription to be
   approved. Approval also issues the publicly trusted release certificate.

### 2. Project Configuration (already done)

The `Ferrite` project, the `release` artifact configuration, and the
`release-signing` policy already exist in the `dczhou` organization. If they
ever need to be recreated, use `.signpath/artifact-configuration.xml` as the
configuration and `Decheng_Zhou` as the signing certificate.

### 3. Trusted Build System (after OSS approval)

1. Add the predefined "GitHub.com" trusted build system to the organization.
2. Link it to the `Ferrite` project.
3. Install the [SignPath GitHub App](https://github.com/apps/signpath) and allow
   access to `dczhou/Ferrite`.
4. Edit the signing policy to require the trusted build system.

The FreeTrial subscription rejects all four operations above with
`The TrustedBuildSystems feature is disabled for this subscription`.

## Testing

### With the Self-Signed Trial Certificate

The trial certificate cannot be used from GitHub Actions (see the FreeTrial
restrictions above), but a maintainer can submit an artifact manually:

1. Assemble an outer ZIP containing `ferrite-portable-windows-x64.zip`,
   `ferrite-windows-x64.msi`, `ferrite-windows-x64-setup.exe`, and
   `ferrite-portableapps.paf.exe`.
2. `POST` it to
   `/Api/v1/{organizationId}/SigningRequests/SubmitWithArtifact` with
   `projectSlug=Ferrite`, `signingPolicySlug=release-signing`,
   `artifactConfigurationSlug=release`, and `artifact=@outer.zip`.
3. Poll `/SigningRequests/{id}/Status` until `workflowStatus` is `Completed`,
   then download `/SigningRequests/{id}/SignedArtifact`.
4. Verify with `osslsigncode verify -in <file>`. With the trial certificate the
   signature is present but the chain check ends in `self-signed certificate`,
   which is expected and does not make Windows trust the binary.

Never publish trial-signed binaries as trusted releases; only a
Foundation-issued certificate changes the SmartScreen result.

### With Production Certificate

After the OSS subscription is approved, SignPath issues the release certificate
and enables trusted build systems. Then set `SIGNPATH_ENABLED=true` and run the
release workflow; future releases use the production certificate
automatically.

## Troubleshooting

### Signing Request Failed

- Check that secrets are configured correctly
- Verify the artifact configuration matches your artifact structure
- Check SignPath dashboard for error details

### Artifact Not Found

- Ensure artifacts are uploaded with `actions/upload-artifact@v4`
- Verify the artifact ID is passed correctly to SignPath action

### Timeout Errors

- SignPath signing can take several minutes
- Default timeout is 600 seconds (10 minutes)
- Increase `wait-for-completion-timeout-in-seconds` if needed

## Related Documentation

- [SignPath Documentation](https://docs.signpath.io/)
- [SignPath GitHub Action](https://github.com/SignPath/github-action-submit-signing-request)
- [Artifact Configuration Reference](https://docs.signpath.io/artifact-configuration/)

## History

- **2026-01-23**: Initial SignPath integration approved and configured
- **2026-12-02**: Created the `dczhou` organization's `Ferrite` project,
  `release` artifact configuration, and `release-signing` policy; validated a
  manual signing request with the self-signed trial certificate. CI signing
  remains blocked until the FreeTrial organization is upgraded to the
  SignPath Foundation OSS subscription.
