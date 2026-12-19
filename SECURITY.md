# Security policy

## Report a vulnerability

[Send a private report to the Braid maintainers](https://github.com/fdatoo/braid/security/advisories/new).
Please keep details out of public issues and discussions. Include the affected
version or commit, the impact you observed and enough detail to reproduce it
with sample data. Remove secrets and personal information.

We will acknowledge your report within three business days. We will use the
private advisory to discuss the fix and agree on a disclosure date with you.

## Supported versions

Until the first stable release, we fix security issues on `main`. After that,
we support the latest stable release and carry fixes forward to `main`. We
publish a patched release and an advisory with upgrade instructions.

## How we handle fixes

Every security fix includes a regression test covering the whole class of
failures and a new row in the [ledger](docs/ledger.md) (AD-8). This policy and
the private reporting channel are the first steps toward AD-13. The M9
release checks will verify that the reporting and response process works.
