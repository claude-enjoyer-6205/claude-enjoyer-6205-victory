# Building

The result is one Windows program, `victory.exe`. It is built for
`x86_64-pc-windows-msvc` on Windows, or cross-built on Linux and run under
Proton. The Rust toolchain is pinned in `rust-toolchain.toml`; `rustup`
installs it by itself the first time `cargo` runs in this folder.

No game files are needed to build, and none are in this repository.

## Windows

You need:

- [rustup](https://rustup.rs);
- the MSVC C++ build tools with a Windows 10 or 11 SDK (the "Desktop
  development with C++" workload of Visual Studio Build Tools).

```powershell
cargo build --release --locked -p victory
```

The program is `target\release\victory.exe`. `Play-VIctory.cmd` finds it
there.

## Linux (cross-build with cargo-xwin)

`cargo-xwin` downloads the Windows SDK and C runtime and links with them, so
no Windows machine is needed. A container keeps the tools off the host; any
recent Fedora toolbox or distrobox works:

```sh
distrobox create --name victory-build --image registry.fedoraproject.org/fedora-toolbox:latest
distrobox enter victory-build

# inside the container, once
sudo dnf install -y clang lld llvm
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source ~/.cargo/env
cargo install cargo-xwin
```

Then, in the repository:

```sh
XWIN_ACCEPT_LICENSE=1 cargo xwin build --release -p victory --target x86_64-pc-windows-msvc
```

`XWIN_ACCEPT_LICENSE=1` accepts Microsoft's licence for the SDK files that
`cargo-xwin` downloads; read it first if you have not. The program is
`target/x86_64-pc-windows-msvc/release/victory.exe`.

The package names above are Fedora's and may differ elsewhere. The first
build downloads the SDK and takes a while.

## The LTO build (opt-in)

```sh
cargo xwin build --profile release-lto -p victory --target x86_64-pc-windows-msvc
```

Fat LTO and one codegen unit, in a folder of its own
(`target/.../release-lto`). It takes several times as long to build.
Another fork measured a small gain from it on an NVIDIA card; it was not
measured here, and the plain release build is what every figure in these
docs was made with. `VICTORY_BUILD_PROFILE=release-lto tools/linux/play.sh`
builds and runs it.

## The diagnostics build

```sh
cargo build --profile diag --features diagnostics -p victory          # Windows
cargo xwin build --profile diag --features diagnostics -p victory --target x86_64-pc-windows-msvc
```

It prints a per-frame breakdown of where time goes and has more counters. It
is slower, and it changes the timings it reports: measure with the release
build ([performance.md](performance.md)).

## Warming the shaders

The title's shaders are translated the first time they are needed, which
stutters. Translate them all ahead of time, once per build of `victory.exe`
(the cache is keyed by the build):

```
victory.exe shaders <dump>\shaders.rpf
```

It takes minutes, uses every core, and can be stopped and started again. The
cache goes to `VICTORY_CACHE_DIR` (default `%LOCALAPPDATA%\victory\cache`),
which must lie outside the repository. On Linux, `tools/linux/play.sh --warm`
does the same under Proton ([linux-proton.md](linux-proton.md)).

## Checks

```sh
cargo xtask policy     # the asset policy: only small text files in the repository
cargo test --workspace # on Windows; tests that need real files skip without them
```

`cargo xtask install-hooks` runs the policy check before every commit
([asset-policy.md](asset-policy.md)).
