# Конфигурация Ambylight (v0.2)

Формат — TOML. Все поля необязательны: отсутствующие секции/поля заполняются
значениями по умолчанию. Файл можно не создавать вообще.

## 1. Пути файла

| ОС | Путь |
|---|---|
| Linux | `$XDG_CONFIG_HOME/ambylight/config.toml`, по умолчанию `~/.config/ambylight/config.toml` |
| Windows | `config.toml` в папке с `.exe`; если папка недоступна для записи — ошибка с подсказкой (fallback `%APPDATA%\ambylight\config.toml`) |

Логика выбора пути живёт только в `core` (`AGENTS.md` §4); CLI и демон его не дублируют.

## 2. Пример полного конфига

```toml
[daemon]
fps = 30
log_level = "info"

[[strips]]
id = 0
name = "left"
enabled = true
gpio = 4
monitor = "DP-1"
mode = "ambilight"
brightness = 80
gamma = 2.2
saturation = 100
chain = ["left", "top", "right", "bottom"]

[strips.leds]
top = 32
right = 18
bottom = 32
left = 0

[strips.reverse]
top = false
right = false
bottom = false
left = false

[[strips]]
id = 1
name = "right"
enabled = true
gpio = 5
monitor = "HDMI-1"
mode = "static"
brightness = 50
chain = ["top", "right", "bottom", "left"]

[strips.leds]
top = 20
right = 10
bottom = 20
left = 10

[strips.reverse]
top = true
right = false
bottom = true
left = false

[strips.mode_params]
color = "#ff8800"

[display]
model = "none"
width = 170
height = 320

[[buttons]]
gpio = 9
action = "next_mode"
debounce_ms = 30
```

## 3. Секции и поля

### 3.1 `[daemon]`

| Поле | Тип | Default | Описание |
|---|---|---|---|
| `fps` | u8 | `30` | Частота захвата/отправки (1–60) |
| `log_level` | string | `"info"` | `trace`/`debug`/`info`/`warn`/`error` |

### 3.2 `[[strips]]` — массив, по записи на ленту

| Поле | Тип | Default | Описание |
|---|---|---|---|
| `id` | u8 | порядок в файле | Уникальный идентификатор ленты |
| `name` | string | `"strip<N>"` | Человекочитаемое имя |
| `enabled` | bool | `true` | Выключенная лента не захватывается и не отправляется |
| `gpio` | u8 | значение board profile (ESP32-C6 SuperMini: `4`) | Пин RMT/WS2812 |
| `monitor` | string | primary monitor | Имя монитора (`DP-1`, `HDMI-1`, …); при старте сверяется со списком реальных |
| `mode` | string | `"ambilight"` | `ambilight` / `static` / `off` (реестр расширяемый) |
| `brightness` | u8 | `100` | 0–100, % |
| `gamma` | f32 | `2.2` | 0.5–5.0 |
| `saturation` | u8 | `100` | 0–200, % |
| `chain` | array | `["left","top","right","bottom"]` | Порядок сторон в физической цепочке |
| `leds` | table | все `0` | Число LED на сторону (`top`/`right`/`bottom`/`left`); 0 — сторона пропущена |
| `reverse` | table | все `false` | Направление обхода каждой стороны |
| `mode_params` | table | `{}` | Параметры режима, см. §3.5 |

Сторона может иметь 0 LED — такая сторона пропускается (не сэмплируется, не рисуется).

### 3.3 `[display]`

| Поле | Тип | Default | Описание |
|---|---|---|---|
| `model` | string | `"none"` | `none` / `st7789` (170×320 и 240×320) |
| `width` | u16 | из модели | Только для валидации; `st7789` принимает 170×320 и 240×320 |
| `height` | u16 | из модели | То же |
| `spi_bus`/`cs`/`dc`/`rst`/`bl` | u8 | из board profile | Опционально; обычно не трогают |

Модель, не поддержанную прошивкой/демоном, выбрать нельзя: конфиг не валидируется,
CLI возвращает ошибку. При `model = "none"` SPI не инициализируется.

### 3.4 `[[buttons]]` — массив, может отсутствовать (0 кнопок)

| Поле | Тип | Default | Описание |
|---|---|---|---|
| `gpio` | u8 | — | Обязателен, если запись есть |
| `action` | string | — | `next_mode`/`prev_mode`/`mode:<id>`/`brightness_up`/`brightness_down`/`toggle`/`off` |
| `debounce_ms` | u16 | `30` | 20–50 |
| `strip` | u8 | — | Целевая лента; без поля действие применяется ко всем |

### 3.5 `[strips.mode_params]`

Параметры режима в формате key-value (на проводе — TLV, см. `docs/protocol-v2.md`).
Для `static` поддерживается `color = "#RRGGBB"`. Неизвестные ключи игнорируются
(forward compatibility), но режим с некорректной длиной параметра отклоняется.

## 4. Значения по умолчанию (сводка, покрыть тестами)

| Параметр | Default |
|---|---|
| `daemon.fps` | 30 |
| `daemon.log_level` | `info` |
| `strips` | одна лента, `enabled = true` |
| `strips.gpio` | 4 (ESP32-C6 SuperMini) |
| `strips.monitor` | primary monitor |
| `strips.mode` | `ambilight` |
| `strips.brightness` | 100 |
| `strips.gamma` | 2.2 |
| `strips.saturation` | 100 |
| `strips.chain` | `["left","top","right","bottom"]` |
| `strips.leds.*` | 0 |
| `display.model` | `none` |
| `buttons` | пусто |
| `buttons.debounce_ms` | 30 |

## 5. Валидация

До применения (и до записи файла) конфиг проверяется целиком:

- `id` уникальны; `gpio` не пересекаются между лентами и кнопками.
- `chain` — перестановка ровно четырёх сторон `left`/`top`/`right`/`bottom` без повторов.
- Сумма LED по сторонам ≤ лимита протокола (см. `docs/protocol-v2.md`).
- `brightness` 0–100, `gamma` 0.5–5.0, `saturation` 0–200, `debounce_ms` 20–50.
- `mode` существует в реестре режимов; параметры режима корректны.
- `display.model` ∈ {`none`, `st7789`}; для `st7789` `width`/`height` ∈ {170×320, 240×320}.
- `action` кнопки — из поддерживаемого списка (или `mode:<id>` с известным id).
- Лимит лент на ESP32-C6 — 2 (два RMT TX-канала); см. `docs/hardware.md`.

При ошибке — понятное сообщение с указанием поля, код возврата 2, без паники.
Запись атомарная: tmp-файл + rename.

## 6. Миграция v1 → v2

Конфиг v1 описывал одну ленту (модель `Geometry` протокола v1: счётчики сторон,
флаги `reverse_*`, флаг `serpentine`). Правила миграции:

1. Секция `[strip]` (одна лента) становится первой записью `[[strips]]`.
2. `leds` копируются без изменений; `reverse.*` копируются без изменений.
3. `serpentine = false` → `chain = ["left","top","right","bottom"]`, все `reverse_* = false`.
4. `serpentine = true` → `chain = ["left","top","right","bottom"]` с реверсом чётных
   сторон: `reverse_top = reverse_bottom = true`, остальные `false`.
   (Змейка выражается через `chain` + `reverse_*`; отдельного флага больше нет.)
5. Отсутствующие поля v2 заполняются defaults (§4): `id = 0`, `name = "strip0"`,
   `enabled = true`, `gpio = 4`, `monitor` = primary, `mode = "ambilight"`,
   `brightness = 100`, `gamma = 2.2`, `saturation = 100`.
6. Новые секции (`[display]`, `[[buttons]]`, `[daemon]`) отсутствуют в v1 → defaults.

Миграция выполняется автоматически при чтении конфига v1 и сразу перезаписывает файл
в формате v2 (с резервной копией `config.toml.bak` рядом). Файл v1 больше не читается
после миграции.

## 7. Хранение на ESP32

Источник истины — конфиг на хосте. Прошивка кэширует последнюю конфигурацию в NVS
(strip configs, режим, яркость), чтобы после включения без хоста лента не мигала и
экран показал последний режим. При подключении хоста кэш перезаписывается актуальным
конфигом.

## 8. State machine режимов

Демон — единственный источник истины: запросы CLI и `ButtonEvent` от прошивки
проходят через одну state machine (`ambylight-core`, `state::ModeEngine`).
Семантика:

- **Порядок циклирования**: `ambilight` → `static` → `off` → `ambilight`
  (`next_mode`/`prev_mode` зациклены).
- **`toggle`**: переключение между `off` и последним режимом, отличным от `off`.
  Память toggle — runtime-состояние демона (в конфиг не пишется); после рестарта
  `toggle` из `off` возвращает первый режим реестра (`ambilight`).
- **`static` без цвета**: переиспользуется цвет из `mode_params.color`; если его
  нет — `#ffffff`. Цвет сохраняется при переходе в другие режимы.
- **`brightness_up`/`brightness_down`**: шаг 10%, кламп 0..=100; на границе —
  no-op.
- **Идемпотентность**: если состояние не изменилось, сообщение не строится и
  конфиг не перезаписывается.
- **Offline**: без подключённого ESP состояние всё равно обновляется и
  персистится; produced-сообщения уходят через link (`NullLink` до появления
  последовательного линка в этапе F).
- **Рассылка**: `SetMode`/`SetBrightness` отправляются по одному сообщению на
  ленту (демон не полагается на `ALL_STRIPS` в `SetMode`).