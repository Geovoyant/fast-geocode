"""Test the documented US address before distributing clients."""
import json
from urllib.request import urlopen

address = '350%205th%20Avenue%2C%20New%20York%2C%20NY%2010118'
for path, key in [
    ('/api?q=' + address, 'features'),
    ('/reverse?lat=40.748429&lon=-73.985033', 'features'),
    ('/v1/places/geocode?q=' + address, 'data'),
]:
    with urlopen("https://api.geovoyant.com" + path, timeout=20) as response:
        body = json.load(response)
    lon, lat = body[key][0]["geometry"]["coordinates"][:2]
    if abs(lon + 73.985033) > 0.002 or abs(lat - 40.748429) > 0.002:
        raise SystemExit(f"Unexpected result from {path}")
    print(path, lon, lat)
