# Ambylight

Ambient-подсветка монитора: камера снимает экран, демон на Linux вычисляет цвета
зон, ESP32 управляет адресной лентой (WS2812/SK6812).

## Структура

- `crates/protocol` — общий `no_std`-крейт с бинарным протоколом, CRC16 и кодеками.
- `crates/daemon` — демон захвата/отправки и CLI.
- `crates/firmware` — прошивка ESP32 (ESP-IDF, `esp-idf-hal`/`esp-idf-svc`).
- `scripts/` — установка systemd user unit и udev-правил.
- `docs/` — протокол, производительность, проверка на железе.

План разработки и обязательные правила — в `PLAN.md` и `AGENTS.md`.

## Сборка

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

## Запуск и прошивка

Инструкции по запуску демона, прошивке ESP32 и автозапуску появятся в этом файле
по мере реализации этапов плана.
