# M8-01 OPC UA client evaluation

Linux x86-64, Rust 1.97.1, 2026-12-17. Choose **async-opcua 0.19.0**. It passed the subscription, secure session, restart and batch read checks. Its RustCrypto implementation adds no OPC UA C toolchain to the shipped driver. The C binding was competitive on read latency, but the default client did not restore the monitored item across a server restart.

| Check | [async-opcua 0.19.0](https://docs.rs/async-opcua/0.19.0/opcua/) | [open62541 0.12.1](https://docs.rs/open62541/0.12.1/open62541/) with [open62541-sys 0.6.7](https://crates.io/crates/open62541-sys/0.6.7), C 1.5.11 |
| --- | --- | --- |
| Monitored items | Received initial values, time-driven updates and changes after writes. Unit test checked 100 and 500 ms sampling on one 100 ms subscription, queue 1 and discard oldest. | Received initial value and change after writing 123 on the C server, sampling 100 ms, queue 1 and discard oldest. |
| Security | None + anonymous and Basic256Sha256 + SignAndEncrypt + password passed against the Rust server. Untrusted leaf rejected and saved as DER. Moving it to trusted enabled login. Wrong password returned BadIdentityTokenRejected. Auto-trust also exercised on the encrypted restart. | None + anonymous passed against C. A separate probe with the optional mbedtls feature connected to the Rust server with Basic256Sha256, SignAndEncrypt and sample1 credentials. A custom verifier pinned the server DER bytes. An empty pin returned BadCertificateUntrusted. The binding also exposes an in-memory trust list. Persisting rejected certificates would require application code. |
| Restart | Old session rejected with BadSessionIdInvalid, new session created, transfer failed, monitored items recreated. Explicitly triggering Publish on reconnection resolved a missing first update in the initial trial. Same gRPC stream received Bad, new initial value 77, then written value 55. Encrypted recovery 484 ms including server restart. Three additional runs took 475.038, 475.901 and 475.157 ms. | Killed and restarted the C server. Original item timed out after 10 s, original client read returned BadServerNotConnected. Creating a fresh client, subscription and item worked. An application would need to handle this case explicitly. |
| 1,000 nodes, warm median | 0.723 ms | 0.576 ms |
| Build and maintenance | MPL-2.0. Registry releases 0.18.0 on 2026-02-24 and 0.19.0 on 2026-07-18. Client feature for production, server for tests. Linux, Windows MSVC and ARM64 use the Rust target toolchain. | MPL-2.0. Binding released 2026-10-22, sys updated 2026-12-14 with C 1.5.11 and Mbed TLS 3.6.8. Requires C compiler, CMake, Python and libclang for bindgen. Windows needs a compatible MSVC and LLVM setup. ARM cross builds need target C compiler, sysroot and corresponding bindgen settings. |

Windows and ARM build requirements are from package inspection. Only Linux was executed. The standalone C comparison and Linux CI fixture are isolated from the Rust workspace. The Linux build took 90 s initially and 39 s on a subsequent clean target with cached downloads. Enabling Mbed TLS 3.6.8 in the separate client probe added 47 s to an existing build. The probe generated a temporary RSA certificate with a matching application URI and used ClientBuilder::default_encryption. It was run manually and is outside the automated fixture.

## Timing observations

Both release clients issued one Value Read over loopback against the same running open62541 server, anonymous, policy None, 1,000 distinct UInt32 variables from `ns=2;i=1` through `ns=2;i=1000`. Timing covers the service call through decoded results, excluding discovery, session setup, node list construction and gRPC. Each client checked all 1,000 results. The first call is warm-up. Raw milliseconds follow in execution order.

| Trial | Warm-up | Five subsequent calls | Median |
| --- | ---: | --- | ---: |
| async-opcua | 4.396678 | 0.875849, 0.974045, 0.723473, 0.685506, 0.672641 | 0.723473 |
| open62541 | 0.796091 | 0.609854, 0.568290, 0.575805, 0.613726, 0.488617 | 0.575805 |
| async-opcua repeat | 1.324501 | 0.991533, 4.703115, 1.166121, 0.937609, 0.898057 | 0.991533 |
| open62541 repeat | 4.673428 | 0.949131, 0.837083, 1.794242, 3.919346, 0.879463 | 0.949131 |

Other builds and tests ran on the same VM. The spread and small sample make a speed ranking unreliable. Initially the C client failed with BadSecurityChecksFailed against the Rust server on None, including a retry with only an anonymous endpoint. We switched both clients to the C server for comparable numbers. The reverse direction, Octavia to the C server, passed read, write and subscription checks.

## Reproduction

Run from the repository root on Linux with ports 4840 and 14840 available.

```bash
bash drivers/opcua/eval/build.sh
cargo test --manifest-path drivers/opcua/eval/Cargo.toml --release --target-dir target/opcua-eval -- --ignored --nocapture
(
  target/opcua-eval/server &
  server=$!
  trap 'kill "$server"' EXIT
  OPEN62541_BENCH="$PWD/target/opcua-eval/release/compare" cargo test --release -p octavia-driver-opcua ac_m8_01 -- --ignored --nocapture
)
OCTAVIA_TEST_OPEN62541="$PWD/target/opcua-eval/server" cargo test --workspace --test m8 opcua -- --nocapture
```

Without `OPEN62541_BENCH` the ignored benchmark starts the in-process Rust server. That run measured 1.285385 ms warm-up and 0.986672, 0.972884, 1.122650, 0.965709 and 1.040463 ms thereafter. The standalone restart probe prints the observed outcome of automatic recovery and checks explicit recreation. Linux CI builds the small example in `eval/server.c` against the packaged open62541 library. The sys crate omitted upstream server_ctt sources, the local package index offered no server and fetching the upstream archive returned HTTP 403. The small fixture gives deterministic writable nodes and a loopback-only listener. Both CI platforms use the Rust server for the full type matrix, security and restart.

## Driver details

The engine supplies the data directory through the default pkiDir. A standalone sidecar falls back to pki/opcua relative to its working directory. The client requests a 60 s session and 5 s request timeout by default. Security defaults to None and anonymous. With a secure policy the library checks the hostname, application URI, validity and trust. Review the rejected certificate against a known fingerprint before moving the file unchanged to trusted. Explicit trustServer allows the library to persist unknown certificates in trusted.

Each engine scan group supplies its period through Subscribe. Groups on one device share the UA subscription. Polling failures go back to the engine. Subscriptions retry with exponential backoff from 250 ms to 2 s. Unknown or invalid NodeIds map to configuration error, timeout to timeout, communication failures to communication failure. Other Bad status codes have subcode zero. Unsupported variants, missing values and UInt64 beyond i64::MAX map to Bad invalid value. DateTime uses Unix milliseconds. Integer writes require finite integral inputs in the destination range. Unsupported DataTypes fail with invalid argument.
