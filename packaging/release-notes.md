## Downloads

| File | Platform |
| --- | --- |
| `ms-terminal-linux-amd64.deb` | Debian, Ubuntu and derivatives (x86_64) |
| `ms-terminal-linux-x86_64.tar.gz` | Other Linux distributions (x86_64) |
| `ms-terminal-macos-arm64.zip` | macOS on Apple Silicon |
| `ms-terminal-macos-x86_64.zip` | macOS on Intel |
| `ms-terminal-windows-x86_64-setup.exe` | Windows x64 installer |
| `ms-terminal-windows-x86_64.zip` | Windows x64 portable ZIP |

Verify a download with `SHA256SUMS`:

```sh
sha256sum --check --ignore-missing SHA256SUMS                  # Linux
grep ms-terminal-macos-arm64.zip SHA256SUMS | shasum -a 256 -c  # macOS (use x86_64 on Intel)
```

## macOS: first launch

The macOS app is not signed with an Apple Developer ID, so Gatekeeper blocks
the first launch. After moving `MS Terminal.app` to `/Applications`, either:

- open it once, then choose **System Settings → Privacy & Security → Open Anyway**, or
- run `xattr -dr com.apple.quarantine "/Applications/MS Terminal.app"`.

The zip also contains `mst`, the command-line launcher. Put it on your `PATH`
to open files and folders in MS Terminal from a shell.
