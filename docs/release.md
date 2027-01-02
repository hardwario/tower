# Releasing

One tag `vX.Y.Z` releases TOWER Playground, the `tower` CLI and the product firmware of one commit
([D23](decisions.md)). The work is done by
[`release.yml`](../.github/workflows/release.yml), whose comments say why each step is as it is; this page is
for the person who releases and for the one who looks after the signing.

## Steps

1. **The version**: the same number in the root `Cargo.toml`, `firmware/Cargo.toml` and `gui/package.json`, and the
   three lockfiles with them. `just versions` compares them.
2. **The notes**: the step "Create draft release" of `release.yml` holds the text of the release page. Say there what
   was not tried on hardware.
3. **The gates and CI**: `just check`, then push to `main` and wait for a green CI. The tag is refused without it.
4. **The dry run**, always after a change to the build or its dependencies:

   ```bash
   gh workflow run release.yml --ref main
   ```

   It builds every file and keeps them as the run's artifacts. It signs nothing and publishes nothing. Try the
   macOS and the Windows app, and flash the firmware to a board of each kind.
5. **The tag**, on the commit of the dry run:

   ```bash
   git tag v1.2.3 <commit> && git push origin v1.2.3
   ```

   A tag can't be moved or deleted (a ruleset), so a release that can't be finished burns its number.
6. **The approvals**: the run stops twice for the `signing` environment's reviewer. In the run, *Review deployments*,
   *signing*, *Approve and deploy*: first for the Windows programs and macOS, then for the installer, which is packed from the
   signed programs. Approve only the run of a tag you pushed yourself.
7. **Afterwards**: download the files as a user would and open them on a clean computer. The app asks
   GitHub for the newest release once a day, so every running TOWER Playground offers this one within a day.

A sign job that failed can be run again without a new tag: put right what is wrong in the environment, in Azure or at
Apple, then `gh run rerun <run> --failed`. The builds are not repeated.

AVG and Avast hold an unknown program at its first start and send it to their lab, signed or not. A person
can send them the Windows files beforehand, as false positives: <https://www.avg.com/en-ww/report-false-positive> and
<https://www.avast.com/report-false-positive>.

## Files

| File | Built by | Signed |
|---|---|---|
| `tower-gui-vX.Y.Z-macos-universal.dmg` | `build-gui` | `sign-macos`: the app inside and the dmg, both notarized |
| `tower-gui-vX.Y.Z-windows-x64-setup.exe` | `build-gui`, packed by `installer` | `sign` (the program inside), then `sign-installer` |
| `tower-gui-vX.Y.Z-windows-x64-portable.zip` | `build-gui` | `sign` (the program inside) |
| `tower-gui-vX.Y.Z-linux-x86_64.AppImage`, `-linux-amd64.deb` | `build-gui` | no |
| `tower-cli-vX.Y.Z-<target>` | `build-cli` | Windows: `sign`; macOS: `sign-macos`, notarized; Linux: no |
| `tower-firmware-vX.Y.Z.zip` | `build-gui` (the images), `firmware` | no |

Each has a `.sha256` beside it and a build-provenance attestation, which
`gh attestation verify <file> --repo hardwario/tower` checks.

## Signing

Only a run of a `v*` tag signs. The sign jobs are apart from the builds, so no build script of a dependency ever runs
next to a credential, and a build never sees one.

### The `signing` environment

In the repository's settings on GitHub: tags `v*` only, a required reviewer (who may approve their own run),
no way past it for administrators. Nothing of it is at the repository's or the organization's level, so no other job can
read it.

| Name | Kind | What it is |
|---|---|---|
| `AZURE_CLIENT_ID` | variable | The Entra app `github-codesign` |
| `AZURE_TENANT_ID`, `AZURE_SUBSCRIPTION_ID` | variable | The company's Azure |
| `APPLE_API_KEY`, `APPLE_API_ISSUER` | variable | The ID of the App Store Connect key and its issuer |
| `APPLE_API_KEY_P8` | secret | The key itself, for the notarization. Other build systems of the company use it too: never revoke it on account of TOWER |
| `APPLE_CERTIFICATE` | secret | The certificate "Developer ID Application: HARDWARIO a.s." with its private key, a `.p12` in base64 |
| `APPLE_CERTIFICATE_PASSWORD` | secret | The password of that `.p12` |

### Windows

Authenticode through Azure Artifact Signing: the account `hardwario`, the certificate profile `hardwario`. There is no key
and no password on GitHub's side. The job asks GitHub for a token that says which repository and environment it is, and the
Entra app trusts exactly one such subject for TOWER (its federated credential `github-tower-signing`):

```text
repo:hardwario/tower:environment:signing
```

A renamed or moved repository has another subject, and the login fails until the credential says it. What GitHub sends
is in `gh api repos/hardwario/tower/actions/oidc/customization/sub`. Microsoft's certificates live for about three days; the
timestamp in the signature is what keeps it valid after that.

### macOS

The app and everything executable in it, the hardened runtime on, a secure timestamp; then Apple's notarization, and its ticket stapled
to the app and to the dmg, so both open without a network. `tower` is a bare program, which can't carry
a ticket: macOS asks Apple about it. The job ends with Gatekeeper's own verdict (`spctl`) on the results.

**The Developer ID certificate is valid until 2027-11-18.** What was signed before that stays valid. For the releases after it: a new
Developer ID Application certificate at <https://developer.apple.com/account> (only the account's holder can make one),
exported with its private key as a `.p12`, then

```bash
base64 -i certificate.p12 | gh secret set APPLE_CERTIFICATE --repo hardwario/tower --env signing
gh secret set APPLE_CERTIFICATE_PASSWORD --repo hardwario/tower --env signing    # asks for it
```
