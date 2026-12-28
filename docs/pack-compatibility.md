# Pack compatibility

Each pack records the schema version it was built with.
Each og version reads exactly one pack schema.

| og version | Reads pack schema |
| --- | --- |
| Unreleased | 15 |
| 1.2.0 | 13 |
| 1.1.0 and 1.1.1 | 12 |

## Upgrade og

When you upgrade to a version that reads a newer schema, rebuild your packs with that version before you switch the server over.
og refuses to open a pack built for an older schema and tells you to rebuild it.

## Packs newer than og

A pack built by a newer og may use a schema your og cannot read.
og refuses to open it and tells you to update og.

## Check what a server runs

[`GET /version`](../contract/openapi.json) returns the server version, the pack's content ID and schema version, and the og version and build time recorded in the pack.

```sh
curl http://127.0.0.1:8080/version
```
