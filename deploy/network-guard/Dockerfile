FROM alpine:3.22@sha256:14358309a308569c32bdc37e2e0e9694be33a9d99e68afb0f5ff33cc1f695dce
RUN apk add --no-cache iptables ip6tables
COPY entrypoint.sh /usr/local/bin/entrypoint.sh
COPY healthcheck.sh /usr/local/bin/healthcheck
RUN chmod 0755 /usr/local/bin/entrypoint.sh /usr/local/bin/healthcheck
ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
