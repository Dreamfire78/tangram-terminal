# Security policy

## Supported versions

Tangram Terminal is in its 0.x phase. Security fixes go into the latest release; older releases are not patched.

## Reporting a vulnerability

Please report security problems **privately**, not in a public issue:

1. Open the **Security** tab of this repository.
2. Choose **Report a vulnerability** (GitHub Private Vulnerability Reporting).
3. Describe what you found, how to reproduce it, which version you tested and what you think the impact is.

Please do not publish details before a fix is available. Reports are handled on a best-effort basis; there is no
guaranteed response time.

## What counts

Examples of things that are interesting: a secret that is stored or logged in the clear, a way to run code or read
files through a crafted remote host or file, a bypass of the host key or certificate checks, or an unexpected network
connection. Tangram Terminal connects only to the targets you choose (SSH hosts, RDP hosts) and has no telemetry or
update check; any other network traffic is a bug.

## Known and intended behavior

- The legacy RDP encryption ("Standard RDP Security", RC4) exists only for old servers, is off by default and must be
  allowed per connection. Connections that use it are marked as insecure. See [docs/rdp.md](docs/rdp.md).
