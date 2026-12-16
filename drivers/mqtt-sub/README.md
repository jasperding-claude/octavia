# octavia.driver.mqtt-sub

Set channel parameters to `{"broker":"tcp://localhost:1883","clientId":"line3","qos":1}`. For TLS use a `tls://` URI with a port. Supply PEM file paths in `ca`, `clientCert` and `clientKey` for mutual TLS. Username and password are optional.

Set device parameters to `{"mode":"subscribe","tsPath":"$.ts"}`. Omit tsPath for receive time. Timestamps accept epoch milliseconds and RFC 3339.

Use a topic filter followed by # and a path starting at $. Examples include `line/+/data#$.press.values[1]`, `records#$[?name=='temp'].value`, `line/##$['air temp']` and `number#$`. Missing values produce Bad quality. A broken connection ends the stream so the engine can mark the device degraded and resubscribe with backoff.
