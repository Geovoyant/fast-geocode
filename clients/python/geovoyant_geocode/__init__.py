"""Geocode addresses and places with Geovoyant."""

from .client import GeocodingError, Geocoder
from .tables import geocode_dataframe

__all__ = [
    "Geocoder",
    "GeocodingError",
    "geocode",
    "reverse",
    "batch",
    "geocode_dataframe",
]


def geocode(query, **options):
    return Geocoder().geocode(query, **options)


def reverse(lat, lon):
    return Geocoder().reverse(lat, lon)


def batch(queries):
    return Geocoder().batch(queries)
