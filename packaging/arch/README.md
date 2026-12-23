# Arch packages

| Package | Builds | Notes |
|---|---|---|
| `mouser` | a `v*` tag's GitHub tarball | The release. |
| `mouser-git` | `main` | Provides `mouser`, for testing between tags. |
| `piper-mouser` | Piper 0.8 plus our drawings | Depends on `mouser`, not `libratbag`. |

`mouser` and `mouser-git` conflict with `libratbag`: same bus name, same
D-Bus policy and activation files. Stock `piper` depends on `libratbag`, so
Piper users want `piper-mouser`.

Nothing from `captures/`, `tools/` or the dev-only udev and D-Bus files is
installed. The daemon runs as root under systemd, so no udev rules ship.

## Cutting a release

1. Bump `version` in the workspace `Cargo.toml`, then `cargo update -w` so
   `Cargo.lock` matches. The PKGBUILDs fetch with `--locked`, which fails on
   a stale lock.
2. Tag and push: `v0.1.0-alpha.1`.
3. In `mouser/`: set `_tag`, reset `pkgrel=1`, run `updpkgsums`, then
   `makepkg -f` and `makepkg --printsrcinfo > .SRCINFO`.
4. Push each package's `PKGBUILD` and `.SRCINFO` to its AUR repo.

`mouser-git` needs no changes per release; its `pkgver()` reads the tag.

## Building locally

    makepkg -si

in a package's directory. `extra-x86_64-build` from `devtools` builds in a
clean chroot, which is what catches a missing dependency.

## Adding a drawing to piper-mouser

Draw it to Piper's rules (`button{N}`, `button{N}-leader`, `button{N}-path`,
`led{N}`..., with N the daemon's index), drop the `.svg` next to the
PKGBUILD, add it to `source=()`, give it a section in `svg-lookup.patch`,
then `updpkgsums`. `check()` runs Piper's own SVG and lookup tests.
