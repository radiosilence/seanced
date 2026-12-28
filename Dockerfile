# séanced as a container. Packages a binary built outside it: CI builds the
# static musl binary per architecture (the `linux-build` job) and builds this
# with dist/ as the context, holding <arch>/seanced, the same binaries a
# release attaches. By hand: `docker build -f Dockerfile dist`.

FROM scratch

ARG TARGETARCH

# rustls-platform-verifier needs a system trust store on Linux and does not
# fall back to compiled-in roots; without this, every HTTPS request —
# MusicBrainz, the Cover Art Archive, the identity provider — fails.
COPY --from=gcr.io/distroless/static:latest@sha256:4c2cd1dee442c9a99924a378c7c126fac8fef14771579ef567c3f2bdd7a5122a \
     /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt

COPY ${TARGETARCH}/seanced /seanced

EXPOSE 8080 8081

USER 1000:1000

LABEL org.opencontainers.image.title="séanced"
LABEL org.opencontainers.image.licenses="MIT"
LABEL org.opencontainers.image.source="https://github.com/radiosilence/seanced"

ENTRYPOINT ["/seanced"]
