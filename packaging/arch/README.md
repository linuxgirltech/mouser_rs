# Arch packages

| Package | Builds | Notes |
|---|---|---|
| `pipsqueak` | a `v*` tag's GitHub tarball | The release. |
| `pipsqueak-git` | `main` | Provides `pipsqueak`, for testing between tags. |
| `piper-pipsqueak` | Piper 0.8 plus the drawings from a `v*` tag | Depends on `pipsqueak`, not `libratbag`. |

`pipsqueak` and `pipsqueak-git` conflict with `libratbag`: same bus name, same
D-Bus policy and activation files. Stock `piper` depends on `libratbag`, so
Piper users want `piper-pipsqueak`.

Nothing from `captures/`, `tools/` or the dev-only udev and D-Bus files is
installed. The daemon runs as root under systemd, so no udev rules ship.

## Cutting a release

1. Bump `version` in the workspace `Cargo.toml`, then `cargo update -w` so
   `Cargo.lock` matches. The PKGBUILDs fetch with `--locked`, which fails on
   a stale lock.
2. Tag and push: `v0.1.0-alpha.1`.
3. In `pipsqueak/`: set `_tag`, reset `pkgrel=1`, run `updpkgsums`, then
   `makepkg -f` and `makepkg --printsrcinfo > .SRCINFO`.
4. In `piper-pipsqueak/`, if `data/piper/svgs/` changed since its last
   release: set `_pipsqueak_tag`, bump `pkgrel`, then the same `updpkgsums`,
   `makepkg -f`, `.SRCINFO`. Its `pkgver` is Piper's, so only `pkgrel`
   moves for new drawings.
5. Push each package's `PKGBUILD` and `.SRCINFO` to its AUR repo.

`pipsqueak-git` needs no changes per release; its `pkgver()` reads the tag.

## Building locally

    makepkg -si

in a package's directory. `extra-x86_64-build` from `devtools` builds in a
clean chroot, which is what catches a missing dependency.

## Adding a drawing to piper-pipsqueak

Drawings live in `data/piper/svgs/`, with their lookup sections in that
folder's `svg-lookup.ini`; see its README for Piper's rules. `piper-pipsqueak`
takes both from the pipsqueak release tarball at `_pipsqueak_tag`: `prepare()`
copies the `.svg` files into Piper's `data/svgs/`, stages them in makepkg's
Piper clone (Piper's `files-in-git` test wants them in its index), applies
`svg-lookup.patch`, then appends our `svg-lookup.ini` to Piper's.

So a new drawing reaches the package with the next tag (release step 4).
`svg-lookup.patch` is only for changes to Piper's own sections, like the
MX Master 3S's USB match. `check()` runs Piper's `check-svg` and
`svg-lookup-check` on the result.
