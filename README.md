# second-screen

Второй экран для ноутбука: Debian 13 (GNOME 48, Wayland) создаёт виртуальный
монитор 1920×1080, кодирует его в H.264 и отдаёт по TCP+TLS клиенту на Windows 10,
который показывает картинку на внешнем мониторе в borderless fullscreen.

Цель: 1080p60, домашняя LAN. Приоритеты: стабильность → задержка → читаемый
текст → простота → внешний вид.

## Состояние

Этап 0 (каркас, CI, диагностика). Реализация захвата, сети и вывода — этапы 1–5.
Актуальный список проверенного: [docs/STATUS.md](docs/STATUS.md).
Риски: [docs/RISKS.md](docs/RISKS.md).

## Состав

```
crates/protocol         сообщения, кадрирование, версии (без платформенных зависимостей)
crates/host-linux       Mutter ScreenCast → PipeWire → GStreamer → H.264
crates/client-windows   Media Foundation → Direct3D 11
crates/probe            диагностика обеих машин: second-screen-probe[.exe]
scripts/probe-linux.sh  тот же отчёт на Debian без установки Rust
docs/                   AGENTS.md, STATUS, RISKS, ADR, инструкции для владельца
```

## Сборка и проверки

```bash
rustup show                                   # toolchain 1.101.0 из rust-toolchain.toml
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Windows-клиент собирается со статическим CRT, `.exe` кладётся артефактом CI.
Версия Rust и `Cargo.lock` зафиксированы.

## Диагностика (этап 0)

Debian:

```bash
bash scripts/probe-linux.sh --out ss-host-report.txt
```

Windows: взять `second-screen-probe.exe` из артефакта CI и выполнить

```cmd
second-screen-probe.exe --report-file ss-client-report.txt
```

Отчёты не содержат имени машины, пользователя, IP и MAC-адресов.
Что присылать и что я жду — в [docs/STAGE-0-CHECKS.md](docs/STAGE-0-CHECKS.md).

## Документация

- [AGENTS.md](AGENTS.md) — правила, команды, проверенные факты.
- [docs/STATUS.md](docs/STATUS.md) — статусы `LOCAL` / `CI` / `NEEDS_HARDWARE`.
- [docs/RISKS.md](docs/RISKS.md) — риски и расхождения с заданием.
- `docs/adr/` — принятые решения и их обоснование.

## Лицензия

MIT, см. [LICENSE](LICENSE).
