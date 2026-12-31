"""Synchronous client for Geovoyant's Photon-compatible GeoJSON endpoints."""

from __future__ import annotations

import json
import math
import os
import time
from collections.abc import Iterable
from email.utils import parsedate_to_datetime
from http.client import HTTPException
from typing import Any
from urllib.error import HTTPError
from urllib.parse import urlencode, urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener

DEFAULT_URL = "https://api.geovoyant.com"
DEFAULT_RETRY_AFTER = 60
Feature = dict[str, Any]


class GeocodingError(Exception):
    """An upstream or transport failure. An empty match list returns None."""

    def __init__(
        self, message: str, status: int | None = None, retry_after: int | None = None
    ):
        super().__init__(message)
        self.status = status
        self.retry_after = retry_after


class _NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def _retry_after(value: str | None) -> int | None:
    if not value:
        return None
    try:
        if value.isdecimal():
            return int(value)
        deadline = parsedate_to_datetime(value)
        return max(0, math.ceil(deadline.timestamp() - time.time()))
    except (ValueError, TypeError, OverflowError, OSError):
        return None


def _coordinate(value: Any, limit: int) -> bool:
    return type(value) in (int, float) and -limit <= value <= limit


def _feature(collection: Any) -> Feature | None:
    if (
        not isinstance(collection, dict)
        or collection.get("type") != "FeatureCollection"
    ):
        raise GeocodingError("Expected a GeoJSON FeatureCollection")
    features = collection.get("features")
    if not isinstance(features, list):
        raise GeocodingError("Missing features array")
    if not features:
        return None
    first = features[0]
    if (
        not isinstance(first, dict)
        or first.get("type") != "Feature"
        or not isinstance(first.get("properties"), dict)
    ):
        raise GeocodingError("Invalid GeoJSON feature")
    geometry = first.get("geometry")
    if not isinstance(geometry, dict) or geometry.get("type") != "Point":
        raise GeocodingError("Expected a GeoJSON point")
    point = geometry.get("coordinates")
    if (
        not isinstance(point, list)
        or len(point) < 2
        or not _coordinate(point[0], 180)
        or not _coordinate(point[1], 90)
    ):
        raise GeocodingError("Invalid GeoJSON coordinates")
    for field in ("attribution", "sources"):
        if field in collection:
            first[field] = collection[field]
    return first


class Geocoder:
    """One client can be reused across forward, reverse and batch lookups."""

    def __init__(
        self,
        api_key: str | None = None,
        *,
        base_url: str = DEFAULT_URL,
        timeout: float = 15,
        max_retry_after: int = DEFAULT_RETRY_AFTER,
    ):
        self._base = base_url.rstrip("/")
        url = urlsplit(self._base)
        if (
            url.scheme not in ("http", "https")
            or not url.hostname
            or url.username is not None
            or url.password is not None
            or url.query
            or url.fragment
        ):
            raise ValueError(
                "Expected a base URL without credentials, query or fragment"
            )
        if (
            not math.isfinite(timeout)
            or timeout <= 0
            or not 0 <= max_retry_after <= 300
        ):
            raise ValueError(
                "Provide a positive timeout and a retry wait from 0 to 300 seconds"
            )
        if api_key is None and self._base == DEFAULT_URL:
            api_key = os.getenv("GEOVOYANT_API_KEY")
        self._headers = {
            "Accept": "application/geo+json",
            "User-Agent": "geovoyant-geocode/0.1",
        }
        if api_key:
            if url.scheme != "https" and url.hostname not in (
                "localhost",
                "127.0.0.1",
                "::1",
            ):
                raise ValueError("An API key requires HTTPS outside localhost")
            if any(c.isspace() for c in api_key):
                raise ValueError("Unexpected whitespace in API key")
            self._headers["Authorization"] = f"Bearer {api_key}"
        self._timeout = timeout
        self._max_retry_after = max_retry_after
        self._opener = build_opener(_NoRedirect())

    def _get(self, path: str, params: dict) -> Feature | None:
        request = Request(
            f"{self._base}/{path}?{urlencode(params)}", headers=self._headers
        )
        retried = False
        while True:
            try:
                with self._opener.open(request, timeout=self._timeout) as response:
                    return _feature(json.load(response))
            except HTTPError as exc:
                delay = _retry_after(exc.headers.get("Retry-After"))
                exc.close()
                if (
                    retried
                    or exc.code not in (429, 503)
                    or delay is None
                    or self._max_retry_after == 0
                    or delay > self._max_retry_after
                ):
                    raise GeocodingError(
                        f"Geocoding failed (HTTP {exc.code})", exc.code, delay
                    ) from None
                retried = True
                time.sleep(delay)
            except (OSError, HTTPException):
                raise GeocodingError("Could not reach the geocoding service") from None
            except ValueError:
                raise GeocodingError("Invalid geocoding response") from None

    def geocode(
        self,
        query: str,
        *,
        lat: float | None = None,
        lon: float | None = None,
        lang: str | None = None,
    ) -> Feature | None:
        """Find a name or address, optionally favoring results near (lat, lon)."""
        if not isinstance(query, str) or not query.strip() or len(query.strip()) > 200:
            raise ValueError("Provide a query of 1 to 200 characters")
        params: dict[str, Any] = {"q": query.strip()}
        if lat is not None or lon is not None:
            params.update(_point(lat, lon))
        if lang is not None:
            params["lang"] = lang
        return self._get("api", params)

    def reverse(self, lat: float, lon: float) -> Feature | None:
        """Look up a WGS84 latitude and longitude, in that order."""
        return self._get("reverse", _point(lat, lon))

    def batch(self, queries: Iterable[str | None]) -> list[Feature | None]:
        """Resolve queries in order, retaining duplicates, blanks and misses."""
        if isinstance(queries, str):
            raise TypeError("Pass a sequence of queries or use geocode for one string")
        return [self._row(query) for query in queries]

    def _row(self, query: str | None) -> Feature | None:
        if query is None or (isinstance(query, str) and not query.strip()):
            return None
        return self.geocode(query)


def _point(lat: float | None, lon: float | None) -> dict:
    if not _coordinate(lat, 90) or not _coordinate(lon, 180):
        raise ValueError("Expected latitude in [-90, 90] and longitude in [-180, 180]")
    return {"lat": lat, "lon": lon}
