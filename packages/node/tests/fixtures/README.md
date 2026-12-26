# Node adapter TLS test fixture

`localhost-cert.pem` and `localhost-key.pem` are a self-signed localhost
certificate/key pair used only by the Node adapter HTTPS and HTTP/2 tests. They
are not distribution material and must not be used outside tests.

Regenerate with:

```sh
openssl req -x509 -newkey rsa:2048 -nodes \
  -keyout localhost-key.pem -out localhost-cert.pem -days 3650 \
  -subj "/CN=localhost" \
  -addext "subjectAltName=DNS:localhost,IP:127.0.0.1"
```
