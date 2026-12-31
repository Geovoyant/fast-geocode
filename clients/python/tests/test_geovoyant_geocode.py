import csv
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from geovoyant_geocode import GeocodingError, Geocoder, geocode_dataframe

POINT = {
    "type": "Feature",
    "geometry": {"type": "Point", "coordinates": [-122.42, 37.77]},
    "properties": {"label": "San Francisco, CA", "source": "osm"},
}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        url = urlsplit(self.path)
        params = parse_qs(url.query)
        self.server.calls.append((url.path, params, self.headers.get("Authorization")))
        q = params.get("q", [""])[0]
        if q in ("wait", "later", "retry", "redirect") and (
            q != "retry" or len(self.server.calls) == 1
        ):
            self.send_response(302 if q == "redirect" else 429)
            self.send_header("Location", "/api?q=elsewhere")
            self.send_header("Retry-After", "9999" if q == "later" else "0")
            self.end_headers()
            return
        self.send_response(503 if q == "offline" else 200)
        self.send_header("Content-Type", "application/geo+json")
        self.end_headers()
        collection = {
            "type": "FeatureCollection",
            "features": [] if q == "miss" else [POINT],
            "attribution": "© OpenStreetMap contributors",
            "sources": [{"id": "osm"}],
        }
        self.wfile.write(json.dumps({} if q == "invalid" else collection).encode())


class GeocodingTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        server = HTTPServer(("127.0.0.1", 0), Handler)
        cls.server = server
        cls.url = f"http://127.0.0.1:{server.server_port}"
        worker = Thread(target=server.serve_forever, daemon=True)
        worker.start()
        cls.addClassCleanup(server.server_close)
        cls.addClassCleanup(server.shutdown)

    def setUp(self):
        self.server.calls = []
        self.client = Geocoder(base_url=self.url)

    def test_forward_reverse_and_credits(self):
        client = Geocoder(api_key="fixture", base_url=self.url)
        result = client.geocode("Café & 5th", lat=0, lon=-122, lang="en")
        self.assertEqual(result["geometry"]["coordinates"], [-122.42, 37.77])
        self.assertEqual(result["sources"][0]["id"], "osm")
        self.assertIn("OpenStreetMap", result["attribution"])
        self.assertEqual(client.reverse(37.77, -122.42), result)
        self.assertEqual(
            self.server.calls,
            [
                (
                    "/api",
                    {
                        "q": ["Café & 5th"],
                        "lat": ["0"],
                        "lon": ["-122"],
                        "lang": ["en"],
                    },
                    "Bearer fixture",
                ),
                ("/reverse", {"lat": ["37.77"], "lon": ["-122.42"]}, "Bearer fixture"),
            ],
        )

    def test_batch_keeps_order_blanks_and_duplicates(self):
        rows = self.client.batch(["one", "", None, "miss", "one"])
        self.assertEqual(rows[1:4], [None, None, None])
        self.assertEqual(rows[0], rows[4])
        self.assertEqual(
            [q["q"][0] for _, q, _ in self.server.calls], ["one", "miss", "one"]
        )
        self.assertTrue(all(auth is None for _, _, auth in self.server.calls))

    def test_retry_is_bounded_and_failures_are_distinct_from_misses(self):
        self.assertIsNotNone(self.client.geocode("retry"))
        self.assertEqual(len(self.server.calls), 2)
        for query, status, calls in [
            ("later", 429, 1),
            ("wait", 429, 2),
            ("redirect", 302, 1),
            ("offline", 503, 1),
            ("invalid", None, 1),
        ]:
            self.server.calls.clear()
            with self.assertRaises(GeocodingError) as caught:
                self.client.geocode(query)
            self.assertEqual(caught.exception.status, status)
            self.assertEqual(len(self.server.calls), calls)

    def test_invalid_queries_do_not_send_requests(self):
        with self.assertRaises(ValueError):
            self.client.geocode("name", lat=1)
        for coords in [(91, 0), (0, -181), (float("nan"), 1)]:
            with self.assertRaises(ValueError):
                self.client.reverse(*coords)
        self.assertEqual(self.server.calls, [])

    def test_csv_command_preserves_rows_and_protects_output_on_failure(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory, "source.csv")
            target = Path(directory, "target.csv")
            command = [
                sys.executable,
                "-m",
                "geovoyant_geocode",
                str(source),
                str(target),
                "--base-url",
                self.url,
                "--column",
                "place",
            ]
            source.write_text(
                'id,place\n001,"Café, CA"\n002,miss\n003,\n', encoding="utf-8"
            )
            subprocess.run(
                command,
                check=True,
                env={**os.environ, "GEOVOYANT_API_KEY": "must-not-leak"},
            )
            self.assertTrue(all(auth is None for _, _, auth in self.server.calls))
            with target.open(encoding="utf-8") as stream:
                rows = list(csv.DictReader(stream))
            self.assertEqual([r["id"] for r in rows], ["001", "002", "003"])
            self.assertEqual([r["gv_lon"] for r in rows], ["-122.42", "", ""])
            self.assertEqual(rows[0]["gv_label"], "San Francisco, CA")
            original = target.read_bytes()
            source.write_text("id,place\n1,offline\n", encoding="utf-8")
            self.assertEqual(subprocess.run(command, capture_output=True).returncode, 1)
            self.assertEqual(target.read_bytes(), original)

    @unittest.skipUnless(importlib.util.find_spec("pandas"), "install the pandas extra")
    def test_pandas(self):
        import pandas as pd

        frame = pd.DataFrame({"address": ["one", pd.NA, "miss"]}, index=[7, 7, 2])
        result = geocode_dataframe(frame, client=self.client)
        self.assertEqual(result.index.tolist(), [7, 7, 2])
        self.assertEqual(result.gv_lon.iloc[0], -122.42)
        self.assertTrue(result.gv_lat.iloc[1:].isna().all())
        self.assertNotIn("gv_lon", frame.columns)

    @unittest.skipUnless(importlib.util.find_spec("polars"), "install the polars extra")
    def test_polars(self):
        import polars as pl

        frame = pl.DataFrame({"address": ["one", None, "miss"]})
        result = geocode_dataframe(frame, client=self.client)
        self.assertEqual(result["gv_lon"].to_list(), [-122.42, None, None])
        self.assertNotIn("gv_lon", frame.columns)
