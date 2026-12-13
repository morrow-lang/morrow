# Verify a Morrow release

A GitHub release can be live while the playground and package managers still serve older versions. The [release workflow](../.github/workflows/release.yml) can skip a registry when its credentials are missing. Check the public downloads and the versions users actually install.

## Check the release files

Set `tag` to the release you want to check. Run these commands from the repository root in Bash.

```sh
tag=v1.2.0
version=${tag#v}
dist=$(mktemp -d)
gh release download "$tag" --dir "$dist" || exit 1
(cd "$dist" && sha256sum -c SHA256SUMS && sha256sum -c BINDINGS-SHA256SUMS) || exit 1
```

Check the [release notes](https://github.com/morrow-lang/morrow/releases), [README](../README.md), [handbook](../site/docs.html) and [changelog](../site/changelog.html) against this version. Try the install commands in a clean environment. Keep historical benchmark and video versions intact.

## Check the website

The production site uses [Cloudflare Workers static assets](../site/wrangler.jsonc). Pushing a tag does not deploy it. Run `mise run test-site` and check that the worker and versioned WebAssembly file agree. Review the upload from the intended checkout.

```sh
rg -F "morrow_wasm-$version.wasm" site/wasm-worker.js
(cd site && wrangler deploy --dry-run --outdir "$dist/worker")
```

For an approved production deployment, run `(cd site && wrangler deploy --message "Morrow $tag")`. Check both domains against the tested files.

```sh
for domain in morrow-lang.org www.morrow-lang.org; do
  for file in index.html docs.html changelog.html playground.html wasm-worker.js "assets/morrow_wasm-$version.wasm"; do
    curl -fsSL "https://$domain/$file" -o "$dist/live" && cmp "site/$file" "$dist/live" || exit 1
  done
done
```

Run a new feature in the [playground](https://morrow-lang.org/playground.html). Check the [organization profile](https://github.com/morrow-lang/.github/blob/main/profile/README.md) for stale examples and links.

## Check distribution

- **Rust and Go.** Check the [published crates](https://crates.io/crates/morrow-lang) and [Go module tag](../go/README.md) against the workspace version. Nix reads the [workspace version](../nix/package.nix).
- **Homebrew.** Check the [tap](https://github.com/niklas-heer/homebrew-tap/blob/main/Formula/morrow.rb) against all four macOS and Linux hashes. The generated update needs installation checks and a merge.
- **Arch Linux.** Verify both Linux hashes in the [package recipe](https://github.com/niklas-heer/arch-repo/blob/main/pkgbuilds/morrow/PKGBUILD). Check the [x86_64 release](https://github.com/niklas-heer/arch-repo/releases/tag/x86_64) for the signed package. Check the version in the database too.
- **JavaScript and Python.** Check `npm view @morrow-lang/morrow version` and [PyPI](https://pypi.org/project/morrow/). A staged npm package still needs approval. Test the [JavaScript tarball](../js/README.md#install) and [Python wheels](../python/README.md#install) from GitHub if a registry is unavailable.
- **Editors.** Check the versions on the [VS Code Marketplace](https://marketplace.visualstudio.com/items?itemName=morrow-lang.morrow) and [Open VSX](https://open-vsx.org/extension/morrow-lang/morrow). Users can also [install the release VSIX](../editors/README.md#vs-code).
