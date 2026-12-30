# Geovoyant geocoding clients

[openapi.yaml](openapi.yaml) is a standalone OpenAPI 3.0.3 description of the US geocoding service at `https://api.geovoyant.com`. No API key is required. Use an optional bearer token to spend your account’s allowance.

| Operation        | GET path             | Inputs                                                                        | Response                                                              |
| ---------------- | -------------------- | ----------------------------------------------------------------------------- | --------------------------------------------------------------------- |
| `geocode`        | `/api`               | Required `q`. Optional `lat` and `lon` together, `lang`, `limit` from 1 to 10 | GeoJSON. One match by default, ranked suggestions with a larger limit |
| `reverseGeocode` | `/reverse`           | Required `lat` and `lon`. Optional `limit=1`, `lang=en`                       | GeoJSON                                                               |
| `geocodePlace`   | `/v1/places/geocode` | Required `q`. Optional `bias=west,south,east,north`, `lang`, `units`          | Native `data`, `meta` and `links`                                     |

All three routes share [request and result limits](https://docs.geovoyant.com/authentication#rate-limits). Add the state to ambiguous US names. Check longitude first in point coordinates. A completed search can return no matches. Honor `Retry-After` on HTTP 429. Keep credits and license links from `sources` or `meta.sources`, including © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright) for OpenStreetMap results. See the [geocoding guide](https://docs.geovoyant.com/geocoding).

## Clients

The release version comes from `info.version` in [openapi.yaml](openapi.yaml). The client code uses [Apache-2.0](../../LICENSE). The [service terms](https://geovoyant.com/terms) and the attribution and license requirements on returned data apply separately.

| Client | Release coordinate | Entry point |
| --- | --- | --- |
| [Go](../go/) | `github.com/Geovoyant/fast-geocode/clients/go@v0.1.0` | `geocode.NewAPIClient(geocode.NewConfiguration()).GeocodingAPI` |
| Java | `com.geovoyant:geocode:0.1.0` | `com.geovoyant.geocode.api.GeocodingApi` |
| Rust | `geovoyant-geocode = "0.1.0"` | `geovoyant_geocode::apis::geocoding_api` |
| C# | `Geovoyant.Geocode` version `0.1.0` | `Geovoyant.Geocode.Api.GeocodingApi` |

## Generate and check

Run from this directory with Bash, Python 3.9+, JDK 17+, curl and sha256sum or shasum. The scripts check SHA-256 pins for OpenAPI Generator 7.14.0 and the Java annotation dependency from Maven Central. For offline runs set `OPENAPI_GENERATOR_JAR` and `ANNOTATIONS_JAR` to the pinned CLI jar and javax.annotation-api 1.3.2.

```sh
./generate.sh
./check.sh
git diff --exit-code -- ../go
```

Pass `go`, `java`, `rust` or `csharp` to generate one client. Output goes under the ignored `generated/` directory. Go generation also refreshes the checked-in module in [clients/go](../go/). Set `OUTPUT_DIR` to a fresh absolute directory to generate separately and leave the checked-in module unchanged.

The check compares Go sources, inspects all four API files, compiles Java and exercises all three routes plus a rate-limit error on a local server. [Check.java](Check.java) includes working request examples. No geocoding requests leave the machine. The [full service contract](https://api.geovoyant.com/v1/openapi.json) describes additional metadata and problem extensions.

## Package locally

```sh
(cd ../go && go test ./...)
mvn -f generated/java/pom.xml package
cargo package --manifest-path generated/rust/Cargo.toml --allow-dirty
dotnet pack generated/csharp/src/Geovoyant.Geocode/Geovoyant.Geocode.csproj -c Release
```

The Rust package has its own workspace and enables HTTPS through rustls. Go releases use a repository tag such as `clients/go/v0.1.0` on the commit containing the generated module. Maven's `central` profile attaches signed artifacts and publishes to Maven Central on deploy. For an approved release use `mvn -Pcentral deploy -s settings.xml -f generated/java/pom.xml` with a `central` server entry, an imported signing key and `MAVEN_GPG_PASSPHRASE`.
