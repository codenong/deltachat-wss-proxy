#ifndef WSBRIDGE_H
#define WSBRIDGE_H

#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct WsBridge WsBridge;

/* Starts the local SOCKS5 proxy (always bound to 127.0.0.1).
 * `config` is "key=value" lines: url, token, relay, sni, port, ports, buffer,
 * keepalive_idle, keepalive_interval, verbose.
 * Returns NULL and writes a message into `err` on failure. */
WsBridge *wsbridge_start(const char *config, char *err, size_t err_len);

/* Stops the proxy and frees the handle. */
void wsbridge_stop(WsBridge *b);

/* Drops all open tunnels so that apps reconnect (call when the network changes). */
void wsbridge_network_changed(const WsBridge *b);

/* Number of open tunnels, or -1 for a NULL handle. */
int wsbridge_active(const WsBridge *b);

/* Local listen port (useful when port=0 was requested). */
int wsbridge_port(const WsBridge *b);

/* Copies the most recent error message into `buf`. */
void wsbridge_last_error(const WsBridge *b, char *buf, size_t len);

#ifdef __cplusplus
}
#endif

#endif
