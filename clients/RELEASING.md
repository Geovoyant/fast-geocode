# Releasing the hosted geocoder

[Hosted geocoding clients](../.github/workflows/geocode.yml) builds on pull requests that change clients, and on manual dispatch. These runs never publish. A **published, stable GitHub Release** tagged `geocode-vX.Y.Z` on a commit in `main` starts distribution. Engine releases use a different version and tag.

## One-time setup

Use the GitHub organization `Geovoyant`, repository `fast-geocode` and workflow filename `geocode.yml` when registering a trusted publisher. Restrict the GitHub environments below to protected `geocode-v*` release tags. Keep keys in the named environment only.

| GitHub environment | Registry | Configuration |
| --- | --- | --- |
| `npm` | npm, `@geovoyant/geocode` | Establish ownership of the npm scope, allow public packages and configure GitHub Actions trusted publishing. |
| `pypi` | PyPI, `geovoyant-geocode` | Register the project or a pending trusted publisher with this environment name. |
| `crates` | crates.io, `geovoyant-geocode` | Establish the HTTP client crate and configure a trusted publisher. The engine crate is separate. |
| `nuget` | NuGet, `Geovoyant.Geocode` | Set repository variable `NUGET_USER` to the owner username and create a matching trusted publishing policy. |
| `central` | Maven Central, `com.geovoyant:geocode` | Verify the namespace. Set `CENTRAL_USERNAME` and `CENTRAL_PASSWORD` to a Central user token pair. Store the armored signing key and its passphrase as `MAVEN_GPG_PRIVATE_KEY` and `MAVEN_GPG_PASSPHRASE`. Publish the corresponding public key to a supported keyserver. |

The Go job uses the built-in GitHub token to create `clients/go/vX.Y.Z` at the verified commit. Allow that tag pattern for the release workflow. It never moves an existing tag.

Some registries require a first upload by an owner before trusted publishing can be configured. If needed, use the reviewed package from a manual build after checking the live API, then configure trust and increment the version for the first automated release. Do not put long-lived registry tokens in the repository.

## Cut a release

1. Change `clients/javascript/package.json`, `clients/python/pyproject.toml` and `clients/openapi/openapi.yaml` together. Use a stable version such as `0.1.0`. Run `python3 clients/check-version.py` with Python 3.11+.
2. Run `clients/check.sh`, `clients/openapi/generate.sh` and `clients/openapi/check.sh`. Commit the regenerated Go module and review the diff. Check the package examples and hosted limits.
3. Merge after CI passes. Run `python3 clients/check-hosted.py` to check public forward, reverse and native lookups with no key. The workflow repeats this check before distribution.
4. Publish a GitHub Release at the matching tag. The build checks all package versions, validates Go output and tests the clients. Separate jobs publish the resulting artifacts. A tag push by itself never publishes.
5. Verify each registry listing, install the published versions in fresh environments, and update rollout notices in the README and `llms.txt` once the service and packages are available.

Publication is independent per registry. If a job fails, fix its setup and retry **only failed jobs**. Never overwrite a released version or reuse a tag for different source.
