# @layfate/actward

npm launcher for [Actward](https://github.com/Layfate/actward): see and approve everything your AI agent does.

```sh
npx @layfate/actward doctor
npm install -g @layfate/actward   # then: actward wrap claude
```

On first run this package downloads the Actward binary for your platform from the matching GitHub release, checks its SHA-256 against the checksums shipped inside this package (taken from GitHub's digest for each release asset when the package was published), and caches it in `~/.actward/bin/v<version>/`. Nothing runs if the checksum does not match.

| Variable | Effect |
|---|---|
| `ACTWARD_BINARY` | Use this binary instead of downloading one |
| `ACTWARD_HOME` | Actward's data directory (default `~/.actward`); the cache lives under it |
| `ACTWARD_DOWNLOAD_BASE` | Alternative release mirror (`<base>/v<version>/<asset>`) |

Prebuilt binaries: Windows x64/arm64, macOS x64/arm64, Linux x64/arm64 (static musl). Anything else: `cargo install --git https://github.com/Layfate/actward actward`.
