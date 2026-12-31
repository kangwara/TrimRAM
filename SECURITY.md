# Security Policy

## Supported Versions

Only the latest release of TrimRAM receives security fixes and updates.

| Version | Supported |
| ------- | --------- |
| 1.1.x   | Yes       |
| 1.0.x   | Security fixes only |

## Reporting a Vulnerability

Please do **not** open a public GitHub issue for security vulnerabilities.

Instead, report them privately using **GitHub Security Advisories**:
https://github.com/kangwara/TrimRAM/security/advisories/new

Include as much detail as possible:
- TrimRAM version and Windows version (10/11, x64)
- Steps to reproduce the issue
- Expected vs. actual behavior and potential impact

I aim to acknowledge reports within 72 hours and provide a fix or status update as soon as practical.

## Notes on Expected Behavior

- **Windows SmartScreen / Antivirus Alerts:** Release binaries are not yet signed with a paid Code Signing certificate, and TrimRAM calls standard Win32 process memory APIs (`OpenProcess`, `GetProcessMemoryInfo`, `EmptyWorkingSet`). You can verify downloads using the SHA-256 checksums published on each release page, or build directly from source.
- **Configuration File:** Settings are stored locally in `trimram.json` alongside the executable. TrimRAM does not collect telemetry or send personal data anywhere. The only outbound network request is checking `api.github.com` when you manually click **Help → Check for updates**.
