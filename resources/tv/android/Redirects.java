package local.streamvault;

import java.io.IOException;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.util.Map;

final class Redirects {
    private static final int TIMEOUT_MS = 30_000;
    private static final int MAX_REDIRECTS = 20;

    private Redirects() {}

    static HttpURLConnection open(String url, String method, Map<String, String> headers, byte[] body)
            throws IOException {
        for (int redirects = 0; redirects <= MAX_REDIRECTS; redirects++) {
            HttpURLConnection connection = (HttpURLConnection) new URL(url).openConnection();
            connection.setInstanceFollowRedirects(false);
            connection.setConnectTimeout(TIMEOUT_MS);
            connection.setReadTimeout(TIMEOUT_MS);
            connection.setRequestMethod(method);
            for (Map.Entry<String, String> header : headers.entrySet()) {
                connection.setRequestProperty(header.getKey(), header.getValue());
            }
            if (body != null) {
                connection.setDoOutput(true);
                try (OutputStream out = connection.getOutputStream()) {
                    out.write(body);
                }
            }
            int status = connection.getResponseCode();
            String location = connection.getHeaderField("Location");
            if (status < 300 || status >= 400 || location == null) {
                return connection;
            }
            connection.disconnect();
            URL from = new URL(url);
            URL to = new URL(from, location);
            if (!to.getProtocol().equals(from.getProtocol()) || !to.getAuthority().equals(from.getAuthority())) {
                headers.remove("Authorization");
            }
            url = to.toString();
            if (status == 303 || ((status == 301 || status == 302) && method.equals("POST"))) {
                method = "GET";
                body = null;
            }
        }
        throw new IOException("too many redirects");
    }
}
