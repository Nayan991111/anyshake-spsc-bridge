# Test data

`forwarder_golden.txt` holds nine lines produced by AnyShake Observer's own
Forwarder formatter (`getDataBytes` / `getChecksum` in
`internal/service/forwarder/start.go`, upstream commit `1b42816`). They cover
a 6-channel 250 SPS event, the `i32::MIN` / `i32::MAX` extremes, an empty
location code and a zero timestamp. The parser must accept every line and the
encoder must reproduce each one byte for byte.
