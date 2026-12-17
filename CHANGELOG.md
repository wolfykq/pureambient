# Changelog

All notable changes to this project are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/), versions
follow [SemVer](https://semver.org/).

## [0.2.0] — 2026-12-17

Первый релиз: переход от камерной схемы (v0.1, не релизовалась) к захвату
экрана и конечная прошивка ESP32-C6. Протокол переработан в v2.

### Протокол (`crates/protocol`)

- Wire-формат v2: заголовок `"AL"` + версия + тип + seq + длина, CRC-16/CCITT-FALSE,
  потоковый декодер с ресинхронизацией.
- Сообщения: `Frame`, `SetBrightness`, `SetStripConfig`, `GetStatus`, `Ack`/`Nack`,
  `SetMode`, `ButtonEvent`, `SetDisplay`, `Hello`/`HelloAck`, `SetButtons`.
- Лимиты: 2 ленты, 8 кнопок, 192 зон, кадр ≤ 1 КБ payload.

### Ядро (`crates/core`)

- Конфиг: defaults, валидация, миграция с v1, атомарная запись; `daemon.port`
  для фиксации серийного порта моста.
- State machine режимов: `ModeEngine` — смена режима/яркости, кнопки,
  кнопки без хоста; единая точка применения для CLI и `ButtonEvent`.
- Синхронизация состояния с ESP: `esp_sync` (полный список сообщений для
  свежего подключения), `hello_ack`.

### Логика лент (`crates/strip-logic`)

- Чистые host-тестируемые расчёты: chain/reverse-маппинг, позиции зон,
  ограничение тока по бюджету USB, интерполяция.

### Демон (`crates/daemon`)

- API: JSON-lines over unix socket, `status`/`monitors`/`strips`/`modes`/
  `display`/`buttons`/`set-mode`/`set-brightness`/`reload`.
- Захват экрана: XcapSource (X11 + Wayland-portal) с обработкой hotplug,
  zone sampler, mock source для тестов; прямый Wayland screencopy backend.
- Серийный линк: автоопределение ESP32-C6 (VID/PID), один Hello-handshake на
  подключение, полный ресинхронизации состояния, backoff-переподключение,
  `ButtonEvent` в state machine демона.
- Поток захвата: отдельный тред, fps-пейсинг, кадры ≤ capacity, пропуск кадров
  вместо накопления очереди; статичные/off-ленты не захватываются.
- Горячий reload: SIGHUP и `reload`-запрос, валидация нового конфига,
  ресинхронизация потоков.

### CLI (`crates/cli`)

- clap-клиент над API демона: режимы, яркость, мониторы, конфиг, статус
  (включая состояние моста), offline-fallback.

### Прошивка (`crates/firmware`, ESP32-C6)

- USB Serial/JTAG-линк с потоковым декодером v2, Hello/HelloAck, Ack/Nack.
- WS2812/SK6812 на RMT: composite-энкодер, до 2 лент (лимит RMT),
  `SetStripConfig` с chain/reverse.
- Режимы на плате: ambilight (кадры с хоста), static, off; гамма/яркость/
  ограничение тока на ESP.
- ST7789 SPI-дисплей (опционально, `none` — без инициализации).
- Кнопки: антидребезг, локальное применение + `ButtonEvent` хосту.
- NVS: конфиги лент и runtime-состояние survive перезагрузки; fail-safe.

### Документация и сборка

- `docs/protocol-v2.md` (актуальный), `docs/config.md`, `docs/hardware.md`,
  `docs/performance.md`; `docs/protocol.md` помечен устаревшим.
- systemd user unit + udev-правило + `scripts/install-linux.sh`;
  автозапуск вместе с графической сессией.
- CI: fmt, clippy `-D warnings`, тесты host-крейтов, отдельная сборка прошивки.

### Исправления

- argb8-буферы screencopy у Wayland-бэкенда.
- ДRAIN буфера декодера прошивки при пустом USB-ринге (пропущенные кадры).
- RMT memory block ≤ 48 слов — иначе две ленты не помещались.
- Стек main-таска прошивки 20 КБ (переполнение при двух лентах + дисплее).
