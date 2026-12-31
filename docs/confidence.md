# Calibrate forward address confidence with a fixed ranker

The offline example writes only the confidence sidecar. Search a separate copy of the pack with its places and any existing ranker, but no confidence sidecar. Keep your live pack unchanged until you have checked the results. Use the same ranker, data and search settings when serving. The pack fingerprint alone cannot detect a change of ranker.

## Prepare independent references

Supply one JSON object per line. Each row represents a distinct address. Keep the intended street and number clean even if the query contains a typo.

```json
{"id":"ref-1","state":"OR","split":"fit","query":"12 Exampel Road, Salem, OR","number":"12","street":"Example Road","lon":-123.0,"lat":44.9,"source":"survey","kind":"typo"}
```

The example is illustrative. Use independently measured coordinates. Hold out entire states from fitting and keep building identities, repeated addresses and source records separate across groups. The command rejects shared states, repeated IDs, quantized points and trimmed case-insensitive duplicate queries. It cannot check that the pack excludes the source data.

- `fit` learns weights for the existing signals.
- `scale` estimates a global logistic correction. Both fitting sets need correct and incorrect eligible results.
- `test` measures performance on previously unseen states. Do not use this split to choose the model or tune a threshold.

State codes are two uppercase letters. Coordinates use WGS84 decimal degrees. Optional `source` and `kind` labels provide breakdowns in the evaluation report.

## Fit and evaluate

```sh
cargo run --locked --release --example calibrate-confidence -- \
  --pack /path/to/copy.ogp --references references.jsonl > scores.jsonl
python3 scripts/confidence.py references.jsonl scores.jsonl > reliability.json
```

For each free-text query, the example requests five results and fits on eligible hits. Correctness requires a point within 50 metres and matching normalized house number and street. This does not test unit identity, delivery eligibility or exact entrance position. The confidence sidecar uses the normal serving format and is loaded at startup. Refit when changing source data or the ranker.

The report evaluates first results only. It shows the unadjusted logistic model (`raw`) and its recalibrated probabilities (`scaled`) on eligible first hits. `all_scored` also includes explicit zero-confidence fallbacks. Empty and unscored rows count toward the denominator for coverage. Check each group's sample size. A missing metric means no qualifying observations.

Brier score is the mean squared probability error. Expected calibration error (ECE) weights each of ten equal-width probability bins by its share of predictions and averages the absolute difference between confidence and accuracy. The last bin includes 1. Lower values are better. A small aggregate ECE can conceal poorly calibrated regions or query types. Thresholds report the share of all requests accepted and the accuracy among them. Wilson intervals assume independent cases and may be too narrow for geographically clustered samples.

Validate separate workloads before relying on these scores for autocomplete, units, other countries, different limits or answers from an external lookup. The model does not assign confidence to results produced outside the Rust searcher.
