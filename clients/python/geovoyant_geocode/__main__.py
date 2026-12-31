"""Stream UTF-8 CSV from files or standard input."""

import argparse
import csv
import os
import sys
from contextlib import contextmanager, nullcontext
from pathlib import Path
from tempfile import NamedTemporaryFile

from .client import DEFAULT_RETRY_AFTER, DEFAULT_URL, GeocodingError, Geocoder
from .tables import COLUMNS, check_columns, fields


@contextmanager
def output_file(path):
    if path == "-":
        yield sys.stdout
        return
    output = Path(path)
    stream = NamedTemporaryFile(
        mode="w", dir=output.parent, delete=False, newline="", encoding="utf-8"
    )
    try:
        with stream:
            yield stream
        os.replace(stream.name, output)
    finally:
        Path(stream.name).unlink(missing_ok=True)


def geocode_csv(source, target, column, client):
    rows = csv.reader(source, strict=True)
    headers = next(rows, [])
    if headers:
        headers[0] = headers[0].removeprefix("\ufeff")
    check_columns(headers, column)
    index = headers.index(column)
    writer = csv.writer(target)
    writer.writerow([*headers, *COLUMNS])
    for row in rows:
        if len(row) != len(headers):
            raise ValueError(f"Wrong number of fields at line {rows.line_num}")
        writer.writerow([*row, *fields(client._row(row[index]))])


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="Append Geovoyant coordinates to UTF-8 CSV."
    )
    parser.add_argument(
        "input", nargs="?", default="-", help="Input CSV or - for stdin"
    )
    parser.add_argument(
        "output", nargs="?", default="-", help="Output CSV or - for stdout"
    )
    parser.add_argument(
        "--column", default="address", help="Input field (default: address)"
    )
    parser.add_argument("--base-url", default=DEFAULT_URL)
    parser.add_argument(
        "--max-retry-after",
        type=int,
        default=DEFAULT_RETRY_AFTER,
        help="Maximum retry delay in seconds (default: %(default)s)",
    )
    args = parser.parse_args(argv)
    try:
        if (
            args.input != "-"
            and Path(args.input).resolve() == Path(args.output).resolve()
        ):
            raise ValueError("Choose a different output path")
        client = Geocoder(base_url=args.base_url, max_retry_after=args.max_retry_after)
        source = (
            nullcontext(sys.stdin)
            if args.input == "-"
            else open(args.input, newline="", encoding="utf-8")
        )
        with source as src, output_file(args.output) as target:
            geocode_csv(src, target, args.column, client)
    except (GeocodingError, ValueError, OSError, csv.Error) as error:
        parser.exit(1, f"Geocoding stopped: {error}\n")


if __name__ == "__main__":
    main()
