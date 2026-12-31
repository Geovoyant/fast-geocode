/** @customfunction */
function GEOVOYANT_GEOCODE(address) {
  return GEOVOYANT_BATCH([[address]]);
}

/** @customfunction */
function GEOVOYANT_REVERSE(latitude, longitude) {
  return GEOVOYANT_BATCH([[latitude, longitude]]);
}

/** Pass a one-column address range or two columns of latitude and longitude.
 * @customfunction
 */
function GEOVOYANT_BATCH(rows) {
  const key = PropertiesService.getScriptProperties().getProperty('GEOVOYANT_API_KEY');
  const options = {
    headers: key ? {Authorization: 'Bearer ' + key} : {},
    muteHttpExceptions: true,
    followRedirects: false
  };
  return rows.map(function (row) {
    const values = row.map(function (value) { return String(value).trim(); });
    if (values.every(function (value) { return !value; })) return ['', '', '', '', ''];
    let path;
    if (values.length === 1 && values[0].length <= 200) {
      path = 'api?q=' + encodeURIComponent(values[0]);
    } else if (values.length === 2 && values[0] && values[1] &&
        Math.abs(Number(values[0])) <= 90 && Math.abs(Number(values[1])) <= 180) {
      path = 'reverse?lat=' + Number(values[0]) + '&lon=' + Number(values[1]);
    } else {
      return ['Invalid input', '', '', '', ''];
    }
    const url = 'https://api.geovoyant.com/' + path;
    let response = UrlFetchApp.fetch(url, options);
    const headers = response.getHeaders();
    const retry = Number(headers['Retry-After'] || headers['retry-after']);
    if ([429,503].includes(response.getResponseCode()) && retry >= 0 && retry <= 5) {
      Utilities.sleep(Math.ceil(retry*1000));
      response = UrlFetchApp.fetch(url, options);
    }
    if (response.getResponseCode() !== 200) {
      throw new Error('Geovoyant HTTP ' + response.getResponseCode() + '. Check your allowance and retry later.');
    }
    const body = JSON.parse(response.getContentText());
    const feature = body.features[0];
    if (!feature) return ['No match', '', '', '', ''];
    const p = feature.properties;
    const coords = feature.geometry.coordinates;
    return [safeText_(p.label || p.name), coords[1], coords[0], safeText_(p.source), safeText_(body.attribution)];
  });
}

function safeText_(value) {
  const text = String(value || '').trim();
  return ['=', '+', '-', '@'].includes(text.charAt(0)) ? "'" + text : text;
}
