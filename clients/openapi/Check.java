import com.geovoyant.geocode.ApiClient;
import com.geovoyant.geocode.ApiException;
import com.geovoyant.geocode.api.GeocodingApi;
import com.sun.net.httpserver.HttpServer;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;

/** Smoke test for generated request paths and decoding. No hosted requests. */
class Check {
    public static void main(String[] args) throws Exception {
        var server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        server.createContext("/", exchange -> {
            var uri = exchange.getRequestURI();
            var query = uri.getRawQuery();
            var status = 200;
            String json;
            String media = "application/geo+json";
            switch (uri.getPath()) {
                case "/api", "/reverse" -> {
                    if (query.contains("q=limited")) {
                        status = 429;
                        media = "application/problem+json";
                        json = "{\"status\":429,\"code\":\"rate_limited\"}";
                    } else {
                        boolean reverse = uri.getPath().equals("/reverse");
                        if (reverse ? !(query.contains("lat=42.3") && query.contains("lon=-71.0"))
                                    : !query.contains("q=Boston")) {
                            status = 400;
                        }
                        json = """
                          {"type":"FeatureCollection","attribution":"Test","sources":[],
                           "features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[-71,42.3]},
                           "properties":{"type":"city","source":"test","label":"Boston"}}]}
                          """;
                    }
                }
                case "/v1/places/geocode" -> {
                    media = "application/json";
                    json = """
                          {"data":[],"meta":{"feed":"places","sources":[],"freshness":"unknown","build":null,
                           "fallback":false,"observed_at":null,"received_at":"2026-12-30T00:00:00Z",
                           "coverage":{"bbox":null,"note":null,"complete":false}},
                           "links":{"self":"/v1/places/geocode?q=NoMatch","next":null}}
                          """;
                }
                default -> { status = 404; json = "{}"; }
            }
            byte[] bytes = json.getBytes(StandardCharsets.UTF_8);
            exchange.getResponseHeaders().set("Content-Type", media);
            exchange.sendResponseHeaders(status, bytes.length);
            try (var out = exchange.getResponseBody()) { out.write(bytes); }
        });
        server.start();
        try {
            var client = new ApiClient();
            client.updateBaseUri("http://127.0.0.1:" + server.getAddress().getPort());
            var api = new GeocodingApi(client);
            var hit = api.geocode("Boston", null, null, null, 1).getFeatures().get(0);
            if (hit.getGeometry().getCoordinates().get(0) != -71.0) throw new AssertionError();
            var address = api.reverseGeocode(42.3, -71.0, 1, "en").getFeatures().get(0);
            if (!"Boston".equals(address.getProperties().getLabel())) throw new AssertionError();
            if (!api.geocodePlace("NoMatch", null, null, null).getData().isEmpty()) throw new AssertionError();
            try {
                api.geocode("limited", null, null, null, null);
                throw new AssertionError("Expected HTTP 429");
            } catch (ApiException error) {
                if (error.getCode() != 429) throw error;
            }
            System.out.println("Generated Java geocoding client passed all three routes and HTTP 429.");
        } finally {
            server.stop(0);
        }
    }
}
