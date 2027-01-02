# Releasing

A `v*` tag makes CI build the archives and create a **draft** prerelease. Nothing is public until the owner publishes it.

## Checklist

- [ ] The version is the same in `crates/client/Cargo.toml`, `crates/shared/Cargo.toml` and `crates/server/Cargo.toml`, and `Cargo.lock` is up to date.
- [ ] The checks in [CONTRIBUTING](../CONTRIBUTING.md) pass, and CI is green.
- [ ] A pull request from a branch called `release/…` is green. It goes through the whole release job, but makes no release. Its artifacts are the packages for the hardware test.
- [ ] The hardware test is done ([cross-platform evidence sheet](hardware-verification.md), [Windows checklist](windows-testing.md)) and its failures are fixed or listed as known limits.
- [ ] The release named `SOURCE_RELEASE` in `packaging/ffmpeg.env` holds the source of the FFmpeg in the Windows ZIP (see below).
- [ ] The date is set in `CHANGELOG.md`, and the release notes in `docs/` are current.
- [ ] All of the above is committed to `main`.
- [ ] **Owner only:** tag that commit and push the tag. The tag must be `v` plus the client version.

  ```sh
  git tag v0.1.0-alpha.1
  git push origin v0.1.0-alpha.1
  ```

- [ ] Wait for CI, then open the draft release. It should have the Linux and Windows archives, the Windows installer, the three `SHA256SUMS` files, Lith's source and FFmpeg's `…-source.tar`.
- [ ] Download the Windows ZIP from the draft, check its SHA-256 and do the core run again: it is a new build.
- [ ] Replace the draft's placeholder text with the release notes.
- [ ] **Owner only:** publish.

## FFmpeg source

The Windows ZIP and the installer carry FFmpeg under GPL version 3. Section 6 of the GPL says that whoever hands out programs must also offer their complete source: FFmpeg, every library built into it, build scripts, patches and configuration. A link to a project's home page is not enough.

`packaging/ffmpeg.env` names one exact build. The source for it is collected once and kept in this repository, as a file in an unpublished draft release, because the builder deletes old builds. The release job checks its SHA-256 and attaches it to Lith's release. It stops if the file is missing or different.

To change FFmpeg:

1. Change the pins in `packaging/ffmpeg.env`. Prefer a build from the last day of a month, because those are kept for two years. Lith needs a GPL variant, as the LGPL ones have no x264.
2. Open a pull request. The **FFmpeg source** workflow collects the source with `packaging/ffmpeg-source/collect.sh` and fails if any part or licence is missing.
3. Put the new `LICENSES.txt` into `packaging/ffmpeg-licenses.txt`.
4. Put a new name for `SOURCE_RELEASE` into `packaging/ffmpeg.env`. Then start the workflow by hand on your branch with the number of the run that collected the source. It makes the draft release and prints the SHA-256 of the parts, which go into `packaging/ffmpeg-source/SHA256SUMS`.

## Undo a bad tag or draft

Only before publishing:

```sh
gh release delete v0.1.0-alpha.1 --yes      # if a draft was created
git push origin :refs/tags/v0.1.0-alpha.1
git tag -d v0.1.0-alpha.1
```

Fix the problem, then tag again. Delete the old draft first, or the job cannot create the new one cleanly. After publishing, do not move a tag; release a new version.
