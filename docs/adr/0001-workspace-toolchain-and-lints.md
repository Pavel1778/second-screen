# ADR 0001: структура workspace, фиксация toolchain и правила линтов

Статус: принято (этап 0). Дата: 2026-12-24.

## Контекст

Проект живёт на двух платформах: Linux-хост и Windows-клиент, плюс общий протокол
и общая диагностика. Владелец требует повторяемых сборок и запрета на `unwrap` в
сетевом коде и при очистке ресурсов.

## Решение

1. Cargo workspace с четырьмя крейтами: `protocol`, `host-linux`,
   `client-windows`, `probe`. Это ровно те границы, что заданы в ТЗ.
2. Toolchain зафиксирован: `rust-toolchain.toml` → `channel = "1.101.0"`,
   компоненты `rustfmt` и `clippy`. `Cargo.lock` хранится в git. CI ставит
   toolchain по этому файлу и сверяет `rustc --version` с пином.
3. `protocol` не имеет платформенных зависимостей. Проверяется в CI:
   `cargo tree -p protocol -e normal` не должен содержать `windows`, `zbus`,
   `tokio`, GStreamer.
4. Линты на уровне workspace (`[workspace.lints]`), чтобы правило нельзя было
   «забыть» в новом крейте:
   - `clippy::unwrap_used`, `clippy::expect_used` — deny;
   - `clippy::undocumented_unsafe_blocks` — deny (каждый `unsafe` с `// Safety:`);
   - `rust::unsafe_op_in_unsafe_fn`, `rust::unused_must_use` — deny.

   В тестах разрешено через `#[allow(...)]` на модуль: это видимое исключение,
   а не глобальное послабление.
5. Windows собирается со статическим CRT (`.cargo/config.toml`,
   `-C target-feature=+crt-static`), чтобы `.exe` не требовал Visual C++
   Redistributable. CI проверяет, что в импортах нет `VCRUNTIME140.dll` и
   `MSVCP140.dll`.

## Следствия

- Компилятор одинаковый локально, в CI и у владельца.
- Крейты `host-linux` и `client-windows` на этапе 0 пустые (stub). CI падает на
  предупреждении `unused_dependencies`, поэтому зависимости добавляются только
  вместе с реализацией, а не заранее.

## Чем проверено

`LOCAL`: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D
warnings`, `cargo test --workspace` в песочнице Debian 13 с toolchain 1.101.0;
`cargo clippy --target x86_64-pc-windows-gnu` для Windows-кода.
