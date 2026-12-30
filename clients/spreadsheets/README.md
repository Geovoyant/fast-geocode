# Geocoding in Google Sheets and Excel

Look up a U.S. address or find the nearest mapped address to a latitude and longitude. These [FastGeoCode](https://github.com/Geovoyant/fast-geocode) examples send the selected values to the hosted geocoding service at `https://api.geovoyant.com`. No API key is required. Use only data you may share with the service. Start with a small range. Each valid row uses one request. Recalculating a formula or retrying a lookup can repeat requests.

Both return five columns in order — place label, latitude, longitude, source ID and attribution. Keep the credit with any shared results. Blank rows stay blank. Unmatched rows say “No match”. Coordinates in a reverse result identify the nearest mapped feature when available.

## Google Sheets

1. Open **Extensions → Apps Script**, paste [google-sheets.gs](google-sheets.gs) and save.
2. Leave five adjacent columns free. Enter one of these formulas in the first output cell.

| Formula                     | Input                          |
| --------------------------- | ------------------------------ |
| `=GEOVOYANT_GEOCODE(A2)`    | One address                    |
| `=GEOVOYANT_REVERSE(B2,C2)` | Latitude, then longitude       |
| `=GEOVOYANT_BATCH(A2:A10)`  | One address per row            |
| `=GEOVOYANT_BATCH(B2:C10)`  | Latitude and longitude columns |

For a private file only, you can add `GEOVOYANT_API_KEY` in **Apps Script → Project Settings → Script properties**. Project editors can read it. Keep ranges small enough for the custom function execution limit. Sheets retries one 429 or 503 with a numeric delay of up to five seconds.

## Excel

1. Open **Automate → New Script** in an Excel client that supports Office Scripts and external calls. Replace the editor contents with [the Office Script](excel-office-script.txt) and save it.
2. Select a bounded range without headers. Use one column of addresses or two columns containing latitude then longitude. For example, try `350 5th Avenue, New York, NY 10118`.
3. Run the script. Leave the API key blank for public access. Use a bearer key only in a trusted private session. Results go into a new worksheet after all lookups succeed.

On a service error the script stops. Respect the indicated delay before rerunning the selection. Run this from Excel because Power Automate does not support Office Script external fetch calls.

## Test locally

From the repository root, run `node --test clients/spreadsheets/sheets.test.mjs` with Node 24. The tests run the scripts against simulated spreadsheet APIs and local responses. They do not require a Microsoft or Google account.
