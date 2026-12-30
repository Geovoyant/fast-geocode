from pathlib import Path
import shutil
import sys
import xml.etree.ElementTree as ET

target, directory, version = sys.argv[1:]
root = Path(directory)
repo = "https://github.com/Geovoyant/fast-geocode"
guide = "https://docs.geovoyant.com/geocoding"
license_file = Path("../../LICENSE")
(root / "LICENSE").write_text(license_file.read_text().rstrip() + "\n")


def replace(path, old, new):
    text = path.read_text()
    if text.count(old) != 1:
        raise ValueError(f"Expected one {old!r} in {path}")
    path.write_text(text.replace(old, new))


if target == "go":
    module = "github.com/Geovoyant/fast-geocode/clients/go"
    replace(root / "go.mod", "\nrequire (\n)\n", "")
    for file in root.glob("*.go"):
        file.write_text("\n".join(line.rstrip() for line in file.read_text().splitlines()).rstrip() + "\n")
    (root / "README.md").write_text(f"""# Geovoyant geocoding for Go

```sh
go get {module}@v{version}
```

```go
import (
    "context"
    "fmt"

    geocode "{module}"
)

func lookup(ctx context.Context) error {{
    client := geocode.NewAPIClient(geocode.NewConfiguration())
    result, _, err := client.GeocodingAPI.Geocode(ctx).Q("350 5th Avenue, New York, NY 10118").Execute()
    if err != nil {{
        return err
    }}
    fmt.Println(result.Features, result.Sources)
    return nil
}}
```

Use `ReverseGeocode(ctx).Lat(lat).Lon(lon).Execute()` for reverse lookups and
`GeocodePlace(ctx).Q(query).Execute()` for native place records. See the
[hosted API guide]({guide}) for limits and source attribution.
The [generator]({repo}/tree/main/clients/openapi) produces this Apache-2.0 client.
""")
elif target == "rust":
    manifest = root / "Cargo.toml"
    replace(manifest, 'name = "geovoyant_geocode"', 'name = "geovoyant-geocode"')
    replace(manifest, 'authors = ["OpenAPI Generator team and contributors"]',
            f'authors = ["Geovoyant"]\nrepository = "{repo}"\nhomepage = "{guide}"\n'
            'include = ["src/**", "README.md", "docs/**", "LICENSE", "Cargo.toml"]')
    replace(manifest, '["json", "multipart"]', '["json", "multipart", "rustls-tls"]')
    with manifest.open("a") as file:
        file.write("\n[workspace]\n")
    readme = root / "README.md"
    text = readme.read_text()
    readme.write_text(text[:text.index("Put the package")] +
                      f"```sh\ncargo add geovoyant-geocode@{version}\n```\n\n" +
                      text[text.index("## Documentation for API"):])
elif target == "java":
    pom = root / "pom.xml"
    text = pom.read_text()
    pom.write_text(text[:text.index("    <profiles>")] + Path("central.xml").read_text() +
                   text[text.index("    <dependencies>"):])
    replace(pom, "            <email></email>", "            <url>https://geovoyant.com</url>")
    ET.parse(pom)
    resources = root / "src/main/resources/META-INF"
    resources.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(license_file, resources / "LICENSE")
elif target == "csharp":
    path = root / "src/Geovoyant.Geocode/Geovoyant.Geocode.csproj"
    tree = ET.parse(path)
    group = tree.find("PropertyGroup")
    for key in ["Copyright", "PackageReleaseNotes"]:
        group.remove(group.find(key))
    for key in ["Company", "Authors"]:
        group.find(key).text = "Geovoyant"
    group.find("AssemblyTitle").text = "Geovoyant.Geocode"
    group.find("Description").text = "Geovoyant geocoding client for US addresses and places."
    ET.SubElement(group, "PackageProjectUrl").text = guide
    ET.indent(tree)
    tree.write(path, encoding="utf-8")
