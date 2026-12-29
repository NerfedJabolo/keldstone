# keldstone-auth-api-key

Optional API key/personal access token issuance, verification, middleware, and
current-user management routes for Keldstone.

Raw keys are returned once on creation. Stores persist only a SHA-256 digest of
the high-entropy secret; middleware attaches an `ApiKeyPrincipal` and scope
guards can enforce OAuth-style scope strings.

The optional `audit` feature records safe key issue/revoke and rejected
authentication events through `keldstone-audit`; key material is never recorded.
