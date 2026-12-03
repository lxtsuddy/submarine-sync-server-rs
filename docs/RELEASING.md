# Releasing

`install.sh` and `submarine-sync update` install the newest `vX.Y.Z` tag, and that tag's
`docker-compose.yml` names the image `ghcr.io/lxtsuddy/submarine-sync-server-rs:X.Y.Z`. So the image
must be on ghcr.io before anyone updates: the tag's workflow pushes it.

1. Set the new version in three places:
   - `Cargo.toml` (`version = "X.Y.Z"`), then run `cargo build` so that `Cargo.lock` follows;
   - `docker-compose.yml` (both `ghcr.io/lxtsuddy/submarine-sync-server-rs:X.Y.Z`);
   - `deploy/kubernetes/base/kustomization.yaml` (`newTag: "X.Y.Z"`).

   The README and `deploy/` files that name the image need the new version too.
   `cargo test --test deploy_test` finds any place you missed.
2. `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (with
   `eval "$(scripts/dev-db.sh)"`), `scripts/parity.sh`.
3. Commit on `master`, then `git tag vX.Y.Z` and `git push origin master vX.Y.Z`.
4. The `release` workflow checks the tag against `Cargo.toml` and runs the Docker and Kubernetes
   suites. Then it pushes the image for amd64 and arm64, and makes the GitHub release.
5. The first time only: on GitHub, make the package `submarine-sync-server-rs` public (Package
   settings → Change visibility), or nobody can pull it without signing in.

A release that fails after the tag was pushed: fix it, delete the tag (`git push origin :vX.Y.Z`,
`git tag -d vX.Y.Z`), and tag again. No image was pushed unless the `publish` job ran.
