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
  -keyout client-key.pem -out /tmp/keldstone-client.csr \
  -subj "/CN=keldstone-client"
printf 'extendedKeyUsage=clientAuth\nbasicConstraints=CA:FALSE\n' \
  > /tmp/keldstone-client.ext
openssl x509 -req -in /tmp/keldstone-client.csr \
  -CA localhost-cert.pem -CAkey localhost-key.pem -CAcreateserial \
  -out client-cert.pem -days 3650 -extfile /tmp/keldstone-client.ext
```

`client-cert.pem` is signed by the `localhost-cert.pem` test CA so the mTLS
test can use `localhost-cert.pem` as its client CA bundle.

`localhost-ocsp.der` is a DER OCSP response for `localhost-cert.pem`, signed by
the same test CA/key and valid for ten years. Regenerate it with:

```sh
printf 'V\t361223104330Z\t\t1C74BAA20B01F251FB48E06DEEC9F8EB555E4E52\tunknown\tCN=localhost\n' \
  > /tmp/keldstone-ocsp-index.txt
openssl ocsp -issuer localhost-cert.pem -cert localhost-cert.pem \
  -reqout /tmp/keldstone-ocsp-req.der -no_nonce
openssl ocsp -index /tmp/keldstone-ocsp-index.txt \
  -rsigner localhost-cert.pem -rkey localhost-key.pem -CA localhost-cert.pem \
  -reqin /tmp/keldstone-ocsp-req.der -respout localhost-ocsp.der -ndays 3650
```

The Node native test verifies the stapled `Cert Status: good` response with
`openssl s_client -status`.
