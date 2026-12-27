# Compatibility

Keep the geocoding API your app already uses.
Point supported requests at fast-geocode, and it answers in the vendor's format from your own pack.

## Compare adapters

Each vendor's guide gives the endpoint to change and what fast-geocode leaves out.

| Adapter | Forward and reverse | Suggestions and lookup | Place search | Batch geocoding |
| --- | --- | --- | --- | --- |
| [Google](google.md) | Geocoding v4 | Places (New) v1 | Text and Nearby Search | Unavailable |
| [Mapbox](mapbox.md) | Geocoding v6 | Search Box v1 | Search Box forward and category search | Geocoding v6, one request |
| [HERE](here.md) | Geocoding and Search v7 | Autosuggest and Lookup | Discover and Browse | Batch v7, file jobs |
| [Precisely](precisely.md) | Geo Addressing v1 | Autocomplete and address lookup | Unavailable | Bulk Geo Addressing v2, file jobs |

## Change the endpoint

- **Direct HTTP.** Replace the vendor host with your server URL followed by the vendor prefix from its guide.
  Keep the method, the versioned path and the request payload.
  Use your gateway's authentication in place of vendor credentials.
- **Existing vendor SDK.** Keep it if you can point it at fast-geocode.
  If you can't, use the HTTP example from the vendor guide.

The guides' examples need a pack that covers the United States.

## Move lookup IDs with your traffic

fast-geocode issues its own IDs, so keep search, suggestions and the follow-up lookup on the same backend.
To move records keyed by a vendor ID, search again with the address or coordinates you have and store the new ID.
Before you switch traffic, replay the requests your app depends on against the pack you will serve.
