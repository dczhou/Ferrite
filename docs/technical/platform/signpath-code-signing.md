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
│  - Portable zip     │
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
│  - Portable zip ✓   │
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
`release-signing`. Override them with the optional repository variables
`SIGNPATH_PROJECT_SLUG` and `SIGNPATH_SIGNING_POLICY_SLUG` if your SignPath
project uses different names.

> **Fork note:** the upstream SignPath organization and GitHub App installation
> belong to `OlaProeis/Ferrite`. A fork cannot reuse the upstream
> `SIGNPATH_API_TOKEN`; it needs its own SignPath project, GitHub App
> installation, and trusted-build link. Until that exists, use the unsigned
> Windows workflow described below.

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
   `SIGNPATH_SIGNING_POLICY_SLUG` variables.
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

1. Accept the invitation to your SignPath OSS organization
2. Log in at https://app.signpath.io

### 2. Project Configuration

1. Create a project named `ferrite`
2. Add the artifact configuration (copy from `.signpath/artifact-configuration.xml`)
3. Create a signing policy named `release-signing`

### 3. Trusted Build System

1. Add the predefined "GitHub.com" trusted build system to your organization
2. Link it to the Ferrite project
3. Install the [SignPath GitHub App](https://github.com/apps/signpath) and allow access to the repository

## Testing

### With Self-Signed Certificate

For initial testing, SignPath provides a self-signed test certificate:

1. Create a test tag: `git tag v0.2.5-hotfix.3-test && git push --tags`
2. Verify the workflow completes successfully
3. Download and test the signed artifacts
4. Delete the test release if needed

### With Production Certificate

After successful testing:

1. Contact SignPath to request the production certificate
2. SignPath will review your setup and import the certificate
3. Future releases will use the production certificate automatically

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
