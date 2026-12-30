"""Shared column layout for the CSV, dataframe and QGIS adapters."""

from .client import Feature, Geocoder

COLUMNS = ("gv_lon", "gv_lat", "gv_label", "gv_source", "gv_attribution")


def fields(feature: Feature | None) -> tuple:
    if feature is None:
        return (None,) * len(COLUMNS)
    lon, lat = feature["geometry"]["coordinates"][:2]
    props = feature["properties"]
    return (
        lon,
        lat,
        props.get("label") or props.get("name"),
        props.get("source"),
        feature.get("attribution"),
    )


def check_columns(names, column):
    if column not in names:
        raise ValueError(f"Missing input column {column!r}")
    if len(set(names)) != len(names) or set(names).intersection(COLUMNS):
        raise ValueError("Use unique input columns without Geovoyant output fields")


def geocode_dataframe(frame, column="address", *, client: Geocoder | None = None):
    """Return a new pandas or Polars DataFrame with five geocoding columns."""
    check_columns(frame.columns, column)
    client = client or Geocoder()
    library = type(frame).__module__.partition(".")[0]
    if library == "polars":
        import polars as pl

        rows = [fields(f) for f in client.batch(frame[column].to_list())]
        return frame.with_columns(
            pl.Series(
                name, [r[i] for r in rows], dtype=pl.Float64 if i < 2 else pl.String
            )
            for i, name in enumerate(COLUMNS)
        )
    if library == "pandas":
        import pandas as pd

        queries = (None if pd.isna(value) else value for value in frame[column])
        rows = [fields(f) for f in client.batch(queries)]
        result = frame.copy()
        for i, name in enumerate(COLUMNS):
            result[name] = pd.array(
                [r[i] for r in rows], dtype="Float64" if i < 2 else "string"
            )
        return result
    raise TypeError("Expected a pandas or Polars DataFrame")
