# Vendored code

`dimpl` 0.9.0 (DTLS, MIT or Apache-2.0, https://github.com/algesten/dimpl), without tests, with one change marked
"Gluur patch": the SRTP profiles that are offered and accepted can be set (`ConfigBuilder::srtp_profiles`). The original always
prefers AES-GCM, which the SG2002 crypto engine cannot do. Drop this copy when a release has such a setting.
