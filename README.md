# cmu-re-bt-pan

Internet for the Mazda CMU150 (firmware 74.00.324A) through the phone's Bluetooth tethering (PAN),
used only when Wi-Fi has no internet. Part of CMU REvised, installed through the Revised Store.

- Wi-Fi with internet is always preferred. When it has none, the daemon `bt-pand` connects PAN to
  the phone, routes traffic over `bnep0` and uses `1.1.1.1` for DNS. When Wi-Fi has internet
  again, the previous routing and DNS are restored and PAN is disconnected.
- While Bluetooth carries the traffic, an icon next to the phone icon in the status bar shows it;
  the icon blinks while data flows.
- The phone must have Bluetooth tethering turned on.

## Build

```sh
./t.sh cargo test
./t.sh cargo zigbuild --release --target arm-unknown-linux-musleabi
sh test/run.sh
```

## License

PolyForm Shield 1.0.0, see `LICENSE`. Third-party material: `THIRD-PARTY-NOTICES.md`.
