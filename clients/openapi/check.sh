#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
out=${OUTPUT_DIR:-generated}
cache=${XDG_CACHE_HOME:-$HOME/.cache}/geovoyant
jar=${OPENAPI_GENERATOR_JAR:-$cache/openapi-generator-cli-7.14.0.jar}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
for path in "$out/go/"*.go ../go/*.go ../go/{go.mod,README.md,LICENSE}; do
  name=$(basename "$path")
  cmp "$out/go/$name" "../go/$name"
done
for source in \
  "$out/go/api_geocoding.go" \
  "$out/java/src/main/java/com/geovoyant/geocode/api/GeocodingApi.java" \
  "$out/rust/src/apis/geocoding_api.rs" \
  "$out/csharp/src/Geovoyant.Geocode/Api/GeocodingApi.cs"; do
  for path in /api /reverse /v1/places/geocode; do
    grep -Fq "$path" "$source" || { echo "$source missing $path" >&2; exit 1; }
  done
done

# The generator bundles Jackson and JSR 305. Java 17+ also needs the Generated annotation.
annotations=${ANNOTATIONS_JAR:-$work/annotations.jar}
if [[ -z ${ANNOTATIONS_JAR:-} ]]; then
  curl -fsSL --retry 2 https://repo.maven.apache.org/maven2/javax/annotation/javax.annotation-api/1.3.2/javax.annotation-api-1.3.2.jar -o "$annotations"
fi
if command -v sha256sum >/dev/null; then checksum=(sha256sum); else checksum=(shasum -a 256); fi
echo "e04ba5195bcd555dc95650f7cc614d151e4bcd52d29a10b8aa2197f3ab89ab9b  $annotations" | "${checksum[@]}" -c -
echo "e03186835022ca02da4aa95e3967b6a3b6d44c2e5f7606e6d5c22466f519c757  $jar" | "${checksum[@]}" -c -
export CLASSPATH="$work:$jar:$annotations"
find "$out/java/src/main/java" -name '*.java' -print0 | xargs -0 java -Xmx256m -XX:ActiveProcessorCount=2 -m jdk.compiler/com.sun.tools.javac.Main -proc:none -encoding UTF-8 -d "$work" Check.java
java -XX:ActiveProcessorCount=2 -Xmx256m Check
