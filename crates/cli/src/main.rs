//! Thin CLI client (`ambylight`): clap subcommands mapping onto daemon API
//! requests (TASK.md §5). Without a running daemon, write commands edit the
//! config file directly and warn that changes apply at daemon start; read
//! commands fall back to the config file as well.
//!
//! Exit codes: 0 — success, 2 — validation/config error, 3 — daemon required
//! but unavailable.

use std::process::ExitCode;

use clap::{Parser, Subcommand};

use ambylight_core::{config, modes, paths, Request, Response, StripConfig};

mod client;

/// Exit code for validation errors.
const EXIT_VALIDATION: u8 = 2;
/// Exit code when the daemon is required but unavailable.
const EXIT_DAEMON_DOWN: u8 = 3;

#[derive(Parser)]
#[command(
    name = "ambylight",
    version,
    about = "Ambient lighting control via ESP32 (v2)"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,

    /// Machine-readable output where supported.
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Run the daemon in the foreground (use systemd for a background service)
    Daemon {
        /// Config file path (default: platform config directory)
        #[arg(long)]
        config: Option<std::path::PathBuf>,
    },
    /// Daemon status
    Status,
    /// Connected monitors
    Monitor {
        #[command(subcommand)]
        command: MonitorCommand,
    },
    /// Config file operations
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Strip management
    Strip {
        #[command(subcommand)]
        command: StripCommand,
    },
    /// Mode operations
    Mode {
        #[command(subcommand)]
        command: ModeCommand,
    },
    /// Display configuration
    Display {
        #[command(subcommand)]
        command: DisplayCommand,
    },
    /// Button management
    Button {
        #[command(subcommand)]
        command: ButtonCommand,
    },
}

#[derive(Subcommand)]
enum MonitorCommand {
    /// List connected monitors
    List,
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Print the config file path
    Path,
    /// Validate the config file
    Validate,
    /// Open the config file in $EDITOR
    Edit,
}

#[derive(Subcommand)]
enum StripCommand {
    /// List configured strips
    List,
    /// Add a strip
    Add {
        /// Strip name
        #[arg(long)]
        name: String,
        /// GPIO for the data line
        #[arg(long)]
        gpio: u8,
        /// Monitor name (default: primary)
        #[arg(long)]
        monitor: Option<String>,
    },
    /// Remove a strip by id
    Remove { id: u8 },
    /// Change a strip setting
    Set {
        /// Strip id
        id: u8,
        /// Setting: leds | chain | reverse | brightness | monitor | mode
        field: String,
        /// Field values (for mode: `--color '#rrggbb'`)
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

#[derive(Subcommand)]
enum ModeCommand {
    /// List registered modes
    List,
    /// Set a mode: `set <mode>` for all strips, `set <strip> <mode>` for one
    Set {
        /// Mode name or strip id
        first: String,
        /// Mode name (when the first argument is a strip id)
        second: Option<String>,
        /// Color for the `static` mode (`#rrggbb`)
        #[arg(long)]
        color: Option<String>,
    },
}

#[derive(Subcommand)]
enum DisplayCommand {
    /// Configure the display
    Set {
        /// Display model: none | st7789
        model: String,
        /// Width in pixels (st7789)
        #[arg(long)]
        width: Option<u16>,
        /// Height in pixels (st7789)
        #[arg(long)]
        height: Option<u16>,
    },
    /// Show display configuration
    Status,
}

#[derive(Subcommand)]
enum ButtonCommand {
    /// List configured buttons
    List,
    /// Add a button
    Add {
        /// GPIO
        #[arg(long)]
        gpio: u8,
        /// Action: next_mode | prev_mode | brightness_up | brightness_down | toggle | off | mode:<name|id>
        #[arg(long)]
        action: String,
        /// Debounce in milliseconds
        #[arg(long, default_value_t = 30)]
        debounce: u16,
        /// Target strip id (default: all strips)
        #[arg(long)]
        strip: Option<u8>,
    },
    /// Remove a button by index
    Remove { index: u8 },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Daemon { config } => run_daemon(config),
        Command::Status => status(cli.json),
        Command::Monitor {
            command: MonitorCommand::List,
        } => monitor_list(cli.json),
        Command::Config { command } => config_command(command),
        Command::Strip { command } => strip_command(command, cli.json),
        Command::Mode { command } => mode_command(command, cli.json),
        Command::Display { command } => display_command(command, cli.json),
        Command::Button { command } => button_command(command, cli.json),
    }
}

// --- helpers ---------------------------------------------------------------

fn validation_error(message: impl std::fmt::Display) -> ExitCode {
    eprintln!("ошибка: {message}");
    ExitCode::from(EXIT_VALIDATION)
}

fn daemon_required(message: impl std::fmt::Display) -> ExitCode {
    eprintln!("демон недоступен: {message}");
    eprintln!("подсказка: запустите `ambylight daemon` или systemd-сервис");
    ExitCode::from(EXIT_DAEMON_DOWN)
}

fn print_json(value: &serde_json::Value) {
    println!("{value}");
}

fn api_error(response: &Response) -> ExitCode {
    validation_error(
        response
            .error
            .as_deref()
            .unwrap_or("неизвестная ошибка демона"),
    )
}

/// Apply a daemon response: `Ok(())` on success, exit code otherwise.
fn expect_ok(response: Response) -> Result<serde_json::Value, ExitCode> {
    if response.ok {
        Ok(response.data.unwrap_or(serde_json::Value::Null))
    } else {
        Err(api_error(&response))
    }
}

/// Edit the config file, then ask a running daemon to reload it.
fn edit_config_and_notify(
    json: bool,
    edit: impl FnOnce(&mut config::Config) -> Result<(), String>,
) -> ExitCode {
    let path = paths::config_path();
    let mut config = match config::load(&path) {
        Ok(config) => config,
        Err(err) => return validation_error(err),
    };
    if let Err(err) = edit(&mut config) {
        return validation_error(err);
    }
    if let Err(err) = config.validate() {
        return validation_error(err);
    }
    if let Err(err) = config::save(&path, &config) {
        return validation_error(err);
    }
    match client::request(&Request::Reload) {
        Ok(response) if response.ok && !json => println!("конфиг перезагружен демоном"),
        Ok(_) if !json => println!("конфиг сохранён"),
        Err(_) if !json => {
            eprintln!("демон не запущен — изменения применятся при его старте")
        }
        _ => {}
    }
    ExitCode::SUCCESS
}

// --- daemon ----------------------------------------------------------------

fn run_daemon(config_path: Option<std::path::PathBuf>) -> ExitCode {
    match ambylight_daemon::Daemon::load(config_path.as_deref()) {
        Ok(daemon) => match daemon.run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("демон: {err}");
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            eprintln!("демон: {err}");
            ExitCode::FAILURE
        }
    }
}

// --- status / monitor ------------------------------------------------------

fn status(json: bool) -> ExitCode {
    match client::request(&Request::Status) {
        Ok(response) => match expect_ok(response) {
            Ok(data) if json => {
                print_json(&data);
                ExitCode::SUCCESS
            }
            Ok(data) => {
                println!("API: v{}", data["api_version"]);
                println!("Версия демона: {}", data["version"].as_str().unwrap_or("?"));
                println!("Аптайм: {} с", data["uptime_secs"]);
                println!("Конфиг: {}", data["config_path"].as_str().unwrap_or("?"));
                println!("FPS: {}", data["fps"]);
                println!("Лент: {}", data["strips"]);
                println!("Дисплей: {}", data["display"].as_str().unwrap_or("?"));
                let esp_connected = data["esp"]["connected"] == serde_json::json!(true);
                if esp_connected {
                    println!(
                        "ESP: connected ({})",
                        data["esp"]["port"].as_str().unwrap_or("?")
                    );
                } else {
                    println!("ESP: отключён");
                }
                ExitCode::SUCCESS
            }
            Err(code) => code,
        },
        Err(err) if client::is_unavailable(&err) => {
            // Offline fallback: show the config summary.
            match config::load(&paths::config_path()) {
                Ok(config) if json => {
                    print_json(&serde_json::json!({
                        "offline": true,
                        "strips": config.strips.len(),
                        "display": config.display.model,
                    }));
                    ExitCode::SUCCESS
                }
                Ok(config) => {
                    eprintln!("демон не запущен — показаны данные из конфига");
                    println!("Лент: {}", config.strips.len());
                    println!("Дисплей: {}", config.display.model);
                    println!("Кнопок: {}", config.buttons.len());
                    ExitCode::SUCCESS
                }
                Err(err) => validation_error(err),
            }
        }
        Err(err) => daemon_required(err),
    }
}

fn monitor_list(json: bool) -> ExitCode {
    match client::request(&Request::Monitors) {
        Ok(response) => match expect_ok(response) {
            Ok(data) if json => {
                print_json(&data);
                ExitCode::SUCCESS
            }
            Ok(data) => {
                if let Some(list) = data.as_array() {
                    for monitor in list {
                        println!(
                            "{} {}x{}{} (x={}, y={})",
                            monitor["name"],
                            monitor["width"],
                            monitor["height"],
                            if monitor["primary"] == serde_json::json!(true) {
                                " [primary]"
                            } else {
                                ""
                            },
                            monitor["x"],
                            monitor["y"]
                        );
                    }
                }
                ExitCode::SUCCESS
            }
            Err(code) => code,
        },
        Err(err) if client::is_unavailable(&err) => daemon_required("мониторы видит только демон"),
        Err(err) => daemon_required(err),
    }
}

// --- config ----------------------------------------------------------------

fn config_command(command: ConfigCommand) -> ExitCode {
    match command {
        ConfigCommand::Path => {
            println!("{}", paths::config_path().display());
            ExitCode::SUCCESS
        }
        ConfigCommand::Validate => {
            let path = paths::config_path();
            match config::load(&path) {
                Ok(_) => {
                    println!("конфиг корректен: {}", path.display());
                    ExitCode::SUCCESS
                }
                Err(err) => validation_error(err),
            }
        }
        ConfigCommand::Edit => {
            let path = paths::config_path();
            if let Err(err) = std::fs::create_dir_all(path.parent().unwrap()) {
                return validation_error(format!("не удалось создать каталог: {err}"));
            }
            if !path.exists() {
                let default = config::Config::default();
                if let Err(err) = config::save(&path, &default) {
                    return validation_error(err);
                }
            }
            let editor = std::env::var("EDITOR")
                .or_else(|_| std::env::var("VISUAL"))
                .unwrap_or_else(|_| "vi".to_string());
            match std::process::Command::new(editor.as_str())
                .arg(&path)
                .status()
            {
                Ok(status) if status.success() => ExitCode::SUCCESS,
                Ok(_) => validation_error("редактор завершил работу с ошибкой"),
                Err(err) => validation_error(format!("редактор '{editor}': {err}")),
            }
        }
    }
}

// --- strips ----------------------------------------------------------------

fn strip_command(command: StripCommand, json: bool) -> ExitCode {
    match command {
        StripCommand::List => strip_list(json),
        StripCommand::Add {
            name,
            gpio,
            monitor,
        } => strip_add(name, gpio, monitor, json),
        StripCommand::Remove { id } => strip_remove(id, json),
        StripCommand::Set { id, field, args } => strip_set(id, &field, &args, json),
    }
}

fn strip_list(json: bool) -> ExitCode {
    match client::request(&Request::Strips) {
        Ok(response) => match expect_ok(response) {
            Ok(data) if json => {
                print_json(&data);
                ExitCode::SUCCESS
            }
            Ok(data) => {
                if let Some(list) = data.as_array() {
                    for strip in list {
                        println!("{}", format_strip(strip));
                    }
                }
                ExitCode::SUCCESS
            }
            Err(code) => code,
        },
        Err(err) if client::is_unavailable(&err) => match config::load(&paths::config_path()) {
            Ok(config) => {
                if json {
                    print_json(&serde_json::to_value(&config.strips).unwrap());
                } else {
                    eprintln!("демон не запущен — список из конфига");
                    for strip in &config.strips {
                        println!("{}", format_strip(&serde_json::to_value(strip).unwrap()));
                    }
                }
                ExitCode::SUCCESS
            }
            Err(err) => validation_error(err),
        },
        Err(err) => daemon_required(err),
    }
}

fn format_strip(strip: &serde_json::Value) -> String {
    let count = |side: &str| {
        strip
            .get("leds")
            .and_then(|leds| leds.get(side))
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
    };
    let leds: Vec<String> = ["top", "right", "bottom", "left"]
        .iter()
        .map(|side| (*side, count(side)))
        .filter(|(_, n)| *n > 0)
        .map(|(side, n)| format!("{side}={n}"))
        .collect();
    format!(
        "id={} name={} gpio={} mode={} brightness={} leds[{}]",
        strip["id"].as_u64().unwrap_or(0),
        strip["name"].as_str().unwrap_or("-"),
        strip["gpio"].as_u64().unwrap_or(0),
        strip["mode"].as_str().unwrap_or("ambilight"),
        strip["brightness"].as_u64().unwrap_or(100),
        leds.join(" "),
    )
}

fn strip_add(name: String, gpio: u8, monitor: Option<String>, json: bool) -> ExitCode {
    edit_config_and_notify(json, move |config| {
        let next_id = config
            .strips
            .iter()
            .filter_map(|s| s.id)
            .max()
            .map_or(0, |max| max + 1);
        config.strips.push(StripConfig {
            id: Some(next_id),
            name: Some(name),
            enabled: Some(true),
            gpio: Some(gpio),
            monitor,
            ..Default::default()
        });
        Ok(())
    })
}

fn strip_remove(id: u8, json: bool) -> ExitCode {
    edit_config_and_notify(json, move |config| {
        let before = config.strips.len();
        config.strips.retain(|s| s.id.unwrap_or(0) != id);
        if config.strips.len() == before {
            return Err(format!("лента id={id} не найдена"));
        }
        Ok(())
    })
}

fn strip_set(id: u8, field: &str, args: &[String], json: bool) -> ExitCode {
    match field {
        "brightness" => {
            let Some(raw) = args.first() else {
                return validation_error("укажите значение яркости 0..=100");
            };
            let Ok(brightness) = raw.parse::<u8>() else {
                return validation_error(format!("яркость '{raw}' не является числом"));
            };
            if brightness > 100 {
                return validation_error("яркость должна быть 0..=100");
            }
            match client::request(&Request::SetBrightness {
                strip: Some(id),
                brightness,
            }) {
                Ok(response) => match expect_ok(response) {
                    Ok(_) => {
                        if !json {
                            println!("яркость ленты {id} = {brightness}");
                        }
                        ExitCode::SUCCESS
                    }
                    Err(code) => code,
                },
                Err(err) if client::is_unavailable(&err) => {
                    edit_config_and_notify(json, move |config| {
                        set_strip_field(config, id, |strip| {
                            strip.brightness = Some(brightness);
                            Ok(())
                        })
                    })
                }
                Err(err) => daemon_required(err),
            }
        }
        "mode" => {
            let Some(mode) = args.first() else {
                return validation_error("укажите режим: ambilight | static | off");
            };
            if modes::mode_by_name(mode).is_none() {
                return validation_error(format!(
                    "неизвестный режим '{mode}' (доступны: ambilight, static, off)"
                ));
            }
            let color = args
                .windows(2)
                .find(|w| w[0] == "--color")
                .map(|w| w[1].clone());
            if mode == "static" && color.is_none() {
                return validation_error("режим static требует --color '#rrggbb'");
            }
            if let Some(color) = &color {
                if !is_hex_color(color) {
                    return validation_error(format!(
                        "цвет '{color}' не является #rrggbb или #rgb"
                    ));
                }
            }
            let request = Request::SetMode {
                strip: Some(id),
                mode: mode.clone(),
                params: color
                    .as_ref()
                    .map(|c| vec![("color".to_string(), c.clone())])
                    .unwrap_or_default(),
            };
            match client::request(&request) {
                Ok(response) => match expect_ok(response) {
                    Ok(_) => {
                        if !json {
                            println!("режим ленты {id} = {mode}");
                        }
                        ExitCode::SUCCESS
                    }
                    Err(code) => code,
                },
                Err(err) if client::is_unavailable(&err) => {
                    edit_config_and_notify(json, move |config| {
                        set_strip_field(config, id, |strip| {
                            strip.mode = Some(mode.clone());
                            if let Some(color) = &color {
                                strip.mode_params = Some(std::collections::BTreeMap::from([(
                                    "color".to_string(),
                                    color.clone(),
                                )]));
                            }
                            Ok(())
                        })
                    })
                }
                Err(err) => daemon_required(err),
            }
        }
        "leds" | "chain" | "reverse" | "monitor" => edit_config_and_notify(json, move |config| {
            set_strip_field(config, id, |strip| match field {
                "leds" => {
                    if args.len() < 2 {
                        return Err("формат: leds <сторона> <число>".to_string());
                    }
                    let side = parse_side(&args[0])
                        .ok_or_else(|| format!("сторона '{}' не распознана", args[0]))?;
                    let count: u8 = args[1]
                        .parse()
                        .map_err(|_| format!("число LED '{}' не распознано", args[1]))?;
                    strip
                        .leds
                        .get_or_insert_with(Default::default)
                        .set(side, count);
                    Ok(())
                }
                "chain" => {
                    if args.is_empty() {
                        return Err("формат: chain left,top,right,bottom".to_string());
                    }
                    let sides: Result<Vec<_>, _> = args[0]
                        .split(',')
                        .map(parse_side)
                        .map(|s| s.ok_or_else(|| "сторона не распознана".to_string()))
                        .collect();
                    let sides = sides.map_err(|e: String| e)?;
                    strip.chain = Some(sides);
                    Ok(())
                }
                "reverse" => {
                    if args.len() < 2 {
                        return Err("формат: reverse <сторона> on|off".to_string());
                    }
                    let side = parse_side(&args[0])
                        .ok_or_else(|| format!("сторона '{}' не распознана", args[0]))?;
                    let value = match args[1].as_str() {
                        "on" | "true" | "1" => true,
                        "off" | "false" | "0" => false,
                        other => return Err(format!("'{other}' — ожидается on или off")),
                    };
                    strip
                        .reverse
                        .get_or_insert_with(Default::default)
                        .set(side, value);
                    Ok(())
                }
                _ => {
                    if args.is_empty() {
                        return Err("формат: monitor <имя>".to_string());
                    }
                    strip.monitor = Some(args[0].clone());
                    Ok(())
                }
            })
        }),
        other => validation_error(format!(
            "неизвестное поле '{other}' (доступны: leds, chain, reverse, brightness, monitor, mode)"
        )),
    }
}

fn set_strip_field(
    config: &mut config::Config,
    id: u8,
    f: impl FnOnce(&mut StripConfig) -> Result<(), String>,
) -> Result<(), String> {
    let idx = config
        .strips
        .iter()
        .position(|s| s.id.unwrap_or(0) == id)
        .ok_or_else(|| format!("лента id={id} не найдена"))?;
    f(&mut config.strips[idx])
}

fn parse_side(value: &str) -> Option<ambylight_core::Side> {
    match value.to_ascii_lowercase().as_str() {
        "top" | "верх" => Some(ambylight_core::Side::Top),
        "right" | "право" => Some(ambylight_core::Side::Right),
        "bottom" | "низ" => Some(ambylight_core::Side::Bottom),
        "left" | "лево" => Some(ambylight_core::Side::Left),
        _ => None,
    }
}

fn is_hex_color(value: &str) -> bool {
    let hex = value.strip_prefix('#').unwrap_or(value);
    (hex.len() == 3 || hex.len() == 6) && hex.chars().all(|c| c.is_ascii_hexdigit())
}

// --- modes -----------------------------------------------------------------

fn mode_command(command: ModeCommand, json: bool) -> ExitCode {
    match command {
        ModeCommand::List => {
            if json {
                let list: Vec<_> = modes::MODES
                    .iter()
                    .map(|m| serde_json::json!({"id": m.id, "name": m.name}))
                    .collect();
                print_json(&serde_json::Value::Array(list));
            } else {
                for mode in modes::MODES {
                    println!("{}  {}", mode.id, mode.name);
                }
            }
            ExitCode::SUCCESS
        }
        ModeCommand::Set {
            first,
            second,
            color,
        } => mode_set(&first, second.as_deref(), color, json),
    }
}

fn mode_set(first: &str, second: Option<&str>, color: Option<String>, json: bool) -> ExitCode {
    let (strip, mode) = match second {
        Some(mode) => {
            let Ok(strip) = first.parse::<u8>() else {
                return validation_error(format!("'{first}' не является ни id ленты, ни режимом"));
            };
            (Some(strip), mode.to_string())
        }
        None => (None, first.to_string()),
    };

    if modes::mode_by_name(&mode).is_none() {
        return validation_error(format!(
            "неизвестный режим '{mode}' (доступны: ambilight, static, off)"
        ));
    }
    if mode == "static" && color.is_none() {
        return validation_error("режим static требует --color '#rrggbb'");
    }
    if let Some(color) = &color {
        if !is_hex_color(color) {
            return validation_error(format!("цвет '{color}' не является #rrggbb или #rgb"));
        }
    }

    let request = Request::SetMode {
        strip,
        mode: mode.clone(),
        params: color
            .as_ref()
            .map(|c| vec![("color".to_string(), c.clone())])
            .unwrap_or_default(),
    };
    match client::request(&request) {
        Ok(response) => match expect_ok(response) {
            Ok(_) => {
                if !json {
                    match strip {
                        Some(id) => println!("режим ленты {id} = {mode}"),
                        None => println!("режим всех лент = {mode}"),
                    }
                }
                ExitCode::SUCCESS
            }
            Err(code) => code,
        },
        Err(err) if client::is_unavailable(&err) => edit_config_and_notify(json, move |config| {
            let mode_name = mode.clone();
            for strip_cfg in &mut config.strips {
                if let Some(id) = strip {
                    if strip_cfg.id.unwrap_or(0) != id {
                        continue;
                    }
                }
                strip_cfg.mode = Some(mode_name.clone());
                if let Some(color) = &color {
                    strip_cfg.mode_params = Some(std::collections::BTreeMap::from([(
                        "color".to_string(),
                        color.clone(),
                    )]));
                }
            }
            Ok(())
        }),
        Err(err) => daemon_required(err),
    }
}

// --- display / buttons -----------------------------------------------------

fn display_command(command: DisplayCommand, json: bool) -> ExitCode {
    match command {
        DisplayCommand::Set {
            model,
            width,
            height,
        } => {
            if !config::DISPLAY_MODELS.contains(&model.as_str()) {
                return validation_error(format!(
                    "неизвестная модель '{model}' (доступны: {})",
                    config::DISPLAY_MODELS.join(", ")
                ));
            }
            if model == "st7789" && width.is_none() && height.is_none() {
                return validation_error(
                    "для st7789 укажите --width и --height (170x320 или 240x320)",
                );
            }
            edit_config_and_notify(json, move |config| {
                config.display.model = model.clone();
                if model == "st7789" {
                    config.display.width = Some(width.unwrap_or(170));
                    config.display.height = Some(height.unwrap_or(320));
                }
                Ok(())
            })
        }
        DisplayCommand::Status => display_status(json),
    }
}

fn display_status(json: bool) -> ExitCode {
    match client::request(&Request::Display) {
        Ok(response) => match expect_ok(response) {
            Ok(data) if json => {
                print_json(&data);
                ExitCode::SUCCESS
            }
            Ok(data) => {
                println!("Модель: {}", data["model"]);
                if data["model"] == "none" {
                    println!("Дисплей отключён");
                } else {
                    println!(
                        "Разрешение: {}x{}",
                        data["width"].as_u64().unwrap_or(0),
                        data["height"].as_u64().unwrap_or(0)
                    );
                }
                ExitCode::SUCCESS
            }
            Err(code) => code,
        },
        Err(err) if client::is_unavailable(&err) => match config::load(&paths::config_path()) {
            Ok(config) if json => {
                print_json(&serde_json::to_value(&config.display).unwrap());
                ExitCode::SUCCESS
            }
            Ok(config) => {
                eprintln!("демон не запущен — данные из конфига");
                println!("Модель: {}", config.display.model);
                ExitCode::SUCCESS
            }
            Err(err) => validation_error(err),
        },
        Err(err) => daemon_required(err),
    }
}

fn button_command(command: ButtonCommand, json: bool) -> ExitCode {
    match command {
        ButtonCommand::List => button_list(json),
        ButtonCommand::Add {
            gpio,
            action,
            debounce,
            strip,
        } => button_add(gpio, action, debounce, strip, json),
        ButtonCommand::Remove { index } => button_remove(index, json),
    }
}

fn button_list(json: bool) -> ExitCode {
    match client::request(&Request::Buttons) {
        Ok(response) => match expect_ok(response) {
            Ok(data) if json => {
                print_json(&data);
                ExitCode::SUCCESS
            }
            Ok(data) => {
                if let Some(list) = data.as_array() {
                    for (idx, button) in list.iter().enumerate() {
                        println!(
                            "{}: gpio={} action={} debounce={} strip={}",
                            idx,
                            button["gpio"],
                            button["action"],
                            button["debounce_ms"],
                            button["strip"].as_u64().unwrap_or(u64::MAX)
                        );
                    }
                }
                ExitCode::SUCCESS
            }
            Err(code) => code,
        },
        Err(err) if client::is_unavailable(&err) => match config::load(&paths::config_path()) {
            Ok(config) => {
                if json {
                    print_json(&serde_json::to_value(&config.buttons).unwrap());
                } else {
                    eprintln!("демон не запущен — список из конфига");
                    for (idx, button) in config.buttons.iter().enumerate() {
                        println!(
                            "{}: gpio={} action={} debounce={}",
                            idx, button.gpio, button.action, button.debounce_ms
                        );
                    }
                }
                ExitCode::SUCCESS
            }
            Err(err) => validation_error(err),
        },
        Err(err) => daemon_required(err),
    }
}

fn button_add(gpio: u8, action: String, debounce: u16, strip: Option<u8>, json: bool) -> ExitCode {
    if !modes::action_is_known(&action) {
        return validation_error(format!(
            "неизвестное действие '{action}' (доступны: next_mode, prev_mode, brightness_up, \
             brightness_down, toggle, off, mode:<name|id>)"
        ));
    }
    edit_config_and_notify(json, move |config| {
        config.buttons.push(ambylight_core::ButtonConfig {
            gpio,
            action,
            debounce_ms: debounce,
            strip,
        });
        Ok(())
    })
}

fn button_remove(index: u8, json: bool) -> ExitCode {
    edit_config_and_notify(json, move |config| {
        let idx = usize::from(index);
        if idx >= config.buttons.len() {
            return Err(format!("кнопка #{index} не найдена"));
        }
        config.buttons.remove(idx);
        Ok(())
    })
}
