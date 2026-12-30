"""Smoke-test seven real geopy parsers against a local Geovoyant API and US pack."""
import unittest

from geopy.geocoders import Geocodio, GoogleV3, MapBox, Nominatim, OpenCage, Pelias, Photon


class Migration(unittest.TestCase):
    def test_new_york(self):
        for client in (Photon, Nominatim, MapBox, GoogleV3, Pelias, Geocodio, OpenCage):
            with self.subTest(client=client.__name__):
                options = dict(domain="127.0.0.1:18125", scheme="http", proxies={},
                               user_agent="geovoyant-compatibility", timeout=15)
                if client not in (Photon, Nominatim, Pelias):
                    options["api_key"] = "geovoyant"
                with client(**options) as geo:
                    place = geo.geocode("350 5th Avenue, New York, NY 10118")
                    self.assertIsNotNone(place)
                    self.assertAlmostEqual(place.latitude, 40.74843, delta=0.001)
                    self.assertAlmostEqual(place.longitude, -73.98503, delta=0.001)
                    back = geo.reverse((place.latitude, place.longitude), exactly_one=True)
                    self.assertIsNotNone(back)
                    self.assertTrue(back.address)
                    self.assertAlmostEqual(back.latitude, place.latitude, delta=0.002)
                    self.assertAlmostEqual(back.longitude, place.longitude, delta=0.002)


if __name__ == "__main__":
    unittest.main()
