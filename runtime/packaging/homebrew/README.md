# Homebrew formula

`stackspirit.rb` is the formula source for a **`homebrew-stackspirit` tap**. It is a template:
`update.sh <version>` fills the version and the four SHA256 hashes from the
release's `SHA256SUMS` file. The formula is not in Homebrew core and this
repository does not create or push a tap.

## Create the tap (owner action)

Create a public GitHub repository named `homebrew-stackspirit` under the same
account as the main repository (`Stack-Spirit/homebrew-stackspirit`). These are
owner actions; Homebrew is not installed in the build container, so the `brew`
commands below were not run here.

Fill the formula for the release first, from a StackSpirit checkout:

```sh
runtime/packaging/homebrew/update.sh 0.5.1-dev
```

Then, in a local clone of the empty tap repository, copy the **filled**
formula:

```sh
mkdir -p Formula
cp /path/to/stackspirit/runtime/packaging/homebrew/stackspirit.rb Formula/stackspirit.rb
git add Formula/stackspirit.rb
git commit -m "stackspirit 0.5.1-dev"
git push origin main
```

Do not copy `stackspirit.rb` before `update.sh` has run: it is either the raw
template with `__STACKSPIRIT_VERSION__`/`__SHA256_*__` placeholders or the
previous release's formula, and will not install the current release.

Users then install with:

```sh
brew tap Stack-Spirit/stackspirit
brew install stackspirit
```

The tap repository name must be `homebrew-stackspirit`;
`brew tap Stack-Spirit/stackspirit` resolves it to
`github.com/Stack-Spirit/homebrew-stackspirit`.

## Update for a release

Publish the GitHub release first (the formula URLs point at release assets, and
assets of a draft release are not public). From this repository:

```sh
runtime/packaging/homebrew/update.sh 0.5.1-dev
```

With no second argument the script downloads
`https://github.com/Stack-Spirit/stackspirit/releases/download/v0.5.1-dev/SHA256SUMS`
(override the base with `STACKSPIRIT_RELEASE_BASE_URL`). To use a local file, or
to write a copy of the formula instead of editing `stackspirit.rb`:

```sh
runtime/packaging/homebrew/update.sh 0.5.1-dev /path/to/SHA256SUMS /tmp/stackspirit.rb
```

The script rewrites the version line and the four platform `sha256` lines in
place, so it works both on the initial template and on a formula that a
previous release already filled. Copy the filled formula to the tap and commit
there; do not commit the unfilled template.

## What the formula does

- Selects the `stackspirit-<version>-<target>.tar.gz` archive for macOS
  arm64/Intel and Linux arm64/Intel.
- Installs the `stackspirit` and `stackspirit-daemon` binaries and, when
  present in the archive, `README.md` and `LICENSE` under the formula's `doc`
  directory.
- Runs `stackspirit --version` as the formula test.
- Requires no build tools; the archive is a prebuilt binary.
