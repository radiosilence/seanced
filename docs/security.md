# Security

- **Three listeners.** The web UI listens on one port behind OpenID Connect.
  MCP and GraphQL listen on another without authentication: the Soulseek
  account is the one configured, or set in the UI, and nothing a request
  carries changes it, but anyone reaching that port drives the client, so it
  must be reachable from the MCP gateway only. `/metrics` has a third port, so
  a scraper can be admitted without being admitted to the second. The Pulumi
  component's NetworkPolicy admits the gateway to one and the metrics agent to
  the other, and nothing else to either.
- **The session layer wraps the router whole.** Every web UI route except
  sign-in, the health probe and static assets is behind it, so a route added
  later is protected by construction.
- **No cross-site requests.** State-changing UI requests must carry
  Datastar's request header, which a cross-site form cannot set, and the
  session cookie is `SameSite=Lax`, `Secure` and `__Host-` prefixed.
- **Peer-chosen text is data.** User, room and file names and messages reach
  the server in form fields, and folders as base64 keys, never interpolated
  into a Datastar expression. The CSP forbids inline scripts and styles, and a
  test renders every page with markup in every field a person or peer controls.
- **Sending a message is confirmed.** It takes the same preview and
  confirmation tokens as the API; the Send button, after a confirmation, is
  what confirms.
- **Files stay where they belong.** File names from peers never leave a job's
  staging directory, and the importer refuses paths that would leave the
  library. A purchase archive naming a path outside itself is refused.
- **Credentials are sealed.** Soulseek credentials are sealed with
  XChaCha20-Poly1305 under `SEAL_KEY` in the database and held in memory only
  as long as the session needs them to log back in. Purchase links carry
  access tokens, so only their host is logged or shown. The key that signs web
  push is made by the service and sealed the same way.
- **Web push says little to its carrier.** A notification passes through the
  browser vendor's service, encrypted to the one browser it is for
  ([RFC 8291](https://www.rfc-editor.org/rfc/rfc8291)), so the vendor learns when
  one is sent and its size, and nothing of what it says. A subscription outlasts
  the sign-in it was made with, so any signed-in browser can end any other's.
  The address a browser gives for itself may only be a public host, as with a
  purchase link, and no redirect from it is followed.
