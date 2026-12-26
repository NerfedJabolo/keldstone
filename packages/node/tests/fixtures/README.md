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

Additional SNI, wildcard, and client-authentication fixtures:

```sh
openssl req -x509 -newkey rsa:2048 -nodes \
  -keyout sni-key.pem -out sni-cert.pem -days 3650 \
  -subj "/CN=api.example.test" \
  -addext "subjectAltName=DNS:api.example.test"

openssl req -x509 -newkey rsa:2048 -nodes \
  -keyout wildcard-key.pem -out wildcard-cert.pem -days 3650 \
  -subj "/CN=*.example.test" \
  -addext "subjectAltName=DNS:*.example.test"

openssl req -newkey rsa:2048 -nodes \
  -keyout client-key.pem -out /tmp/rustify-client.csr \
  -subj "/CN=rustify-client"
printf 'extendedKeyUsage=clientAuth\nbasicConstraints=CA:FALSE\n' \
  > /tmp/rustify-client.ext
openssl x509 -req -in /tmp/rustify-client.csr \
  -CA localhost-cert.pem -CAkey localhost-key.pem -CAcreateserial \
  -out client-cert.pem -days 3650 -extfile /tmp/rustify-client.ext
```

`client-cert.pem` is signed by the `localhost-cert.pem` test CA so the mTLS
test can use `localhost-cert.pem` as its client CA bundle.
