# @layfate/agentgate

npm launcher for [AgentGate](https://github.com/Layfate/agentgate): see and approve everything your AI agent does.

```sh
npx @layfate/agentgate doctor
npm install -g @layfate/agentgate   # then: agentgate wrap claude
```

On first run this package downloads the AgentGate binary for your platform from the matching GitHub release, checks its SHA-256 against the checksums shipped inside this package (taken from GitHub's digest for each release asset when the package was published), and caches it in `~/.agentgate/bin/v<version>/`. Nothing runs if the checksum does not match.

| Variable | Effect |
|---|---|
| `AGENTGATE_BINARY` | Use this binary instead of downloading one |
| `AGENTGATE_HOME` | AgentGate's data directory (default `~/.agentgate`); the cache lives under it |
| `AGENTGATE_DOWNLOAD_BASE` | Alternative release mirror (`<base>/v<version>/<asset>`) |

Prebuilt binaries: Windows x64/arm64, macOS x64/arm64, Linux x64/arm64 (static musl). Anything else: `cargo install --git https://github.com/Layfate/agentgate agentgate`.
