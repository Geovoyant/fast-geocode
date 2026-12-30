# Geovoyant geocoding for Go

```sh
go get github.com/Geovoyant/fast-geocode/clients/go@v0.1.0
```

```go
import (
    "context"
    "fmt"

    geocode "github.com/Geovoyant/fast-geocode/clients/go"
)

func lookup(ctx context.Context) error {
    client := geocode.NewAPIClient(geocode.NewConfiguration())
    result, _, err := client.GeocodingAPI.Geocode(ctx).Q("350 5th Avenue, New York, NY 10118").Execute()
    if err != nil {
        return err
    }
    fmt.Println(result.Features, result.Sources)
    return nil
}
```

Use `ReverseGeocode(ctx).Lat(lat).Lon(lon).Execute()` for reverse lookups and
`GeocodePlace(ctx).Q(query).Execute()` for native place records. See the
[hosted API guide](https://docs.geovoyant.com/geocoding) for limits and source attribution.
The [generator](https://github.com/Geovoyant/fast-geocode/tree/main/clients/openapi) produces this Apache-2.0 client.
