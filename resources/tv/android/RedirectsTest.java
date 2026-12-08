package local.streamvault;

import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.Map;

final class RedirectsTest {
    private RedirectsTest() {}

    public static void main(String[] args) throws IOException {
        HttpServer script = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        HttpServer content = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        String[] seen = new String[3];
        content.createContext("/", exchange -> {
            seen[0] = exchange.getRequestMethod();
            seen[1] = exchange.getRequestHeaders().getFirst("Authorization");
            seen[2] = new String(read(exchange.getRequestBody()), StandardCharsets.UTF_8);
            answer(exchange, 200, null);
        });
        script.createContext("/", exchange -> {
            read(exchange.getRequestBody());
            answer(exchange, 302, "http://127.0.0.1:" + content.getAddress().getPort() + "/echo");
        });
        script.start();
        content.start();
        try {
            Map<String, String> headers = new HashMap<>();
            headers.put("Authorization", "Bearer token");
            headers.put("Content-Type", "text/plain");
            String url = "http://127.0.0.1:" + script.getAddress().getPort() + "/exec";
            byte[] body = "{\"token\":\"t\"}".getBytes(StandardCharsets.UTF_8);
            HttpURLConnection answered = Redirects.open(url, "POST", headers, body);
            check(answered.getResponseCode() == 200, "status " + answered.getResponseCode());
            check(answered.getURL().getPort() == content.getAddress().getPort(), "url " + answered.getURL());
            check("GET".equals(seen[0]), "method " + seen[0]);
            check(seen[1] == null, "Authorization " + seen[1]);
            check(seen[2].isEmpty(), "body " + seen[2]);
        } finally {
            script.stop(0);
            content.stop(0);
        }
        System.out.println("A POST redirected to another host goes on as a GET without its body or Authorization.");
    }

    private static void answer(HttpExchange exchange, int status, String location) throws IOException {
        if (location != null) {
            exchange.getResponseHeaders().set("Location", location);
        }
        exchange.sendResponseHeaders(status, -1);
        exchange.close();
    }

    private static byte[] read(InputStream in) throws IOException {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        byte[] buffer = new byte[4096];
        for (int n; (n = in.read(buffer)) > 0; ) {
            bytes.write(buffer, 0, n);
        }
        return bytes.toByteArray();
    }

    private static void check(boolean ok, String what) {
        if (!ok) {
            throw new AssertionError(what);
        }
    }
}
