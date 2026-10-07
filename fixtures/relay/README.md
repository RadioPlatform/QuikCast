# Relay TLS test fixture

`localhost-cert.der` and `localhost-key.der` are a self-signed localhost-only certificate and deliberately public throwaway PKCS#8 private key for automated relay tests. They are not production credentials or roots. Generated with OpenSSL on 2026-10-07, SAN `DNS:localhost,IP:127.0.0.1`, CA false, ten-year validity. The default production WebPKI trust store rejects this certificate; a unit test injects it into a test-only transport trust store to verify HTTPS and Basic-auth request framing.

Regenerate with `openssl req -x509 -newkey rsa:2048 -nodes`, matching SAN/basic constraints, then export the certificate with `openssl x509 -outform DER` and key with `openssl pkcs8 -topk8 -nocrypt -outform DER`. Never reuse this key for service deployment.
