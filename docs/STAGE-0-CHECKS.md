# Этап 0: что нужно прогнать на ваших машинах

Всё ниже — только чтение. Ничего не устанавливается (кроме, при желании, `vainfo`),
ничего не запускается в фоне, права root не нужны.

## 1. Debian-хост (GNOME 48, Wayland)

### 1.1. Скрипт диагностики (без Rust)

```bash
cd second-screen        # каталог репозитория
bash scripts/probe-linux.sh --out ~/ss-host-report.txt
cat ~/ss-host-report.txt
```

Ожидаемо: текстовый отчёт с разделами `system`, `session`, `gnome`, `pipewire`,
`gstreamer`, `va_api`, `displays`, `network` и кодом возврата 0.

На что я буду смотреть (и что означает отклонение):

| Поле | Ожидание на GNOME 48 | Если иначе |
| --- | --- | --- |
| `screencast_api_version` | `4` | другая версия → другой набор сигналов/свойств, правим код под неё |
| `session_type` | `wayland` | `x11` → захват через Mutter всё равно возможен, но проверим отдельно |
| `element_vah264enc` | `yes` при Intel/AMD GPU | `no` → остаётся программный `x264enc` |
| `plugin_va_features` | больше 0 | `0` → VA-API недоступен GStreamer'у, даже если драйвер есть |
| `h264_encoders` | строка с `VAEntrypointEncSlice` | `none` → аппаратного энкодера нет |
| `connector_*_has_1920x1080` | `yes` у подключённого монитора | `no` → 1080p на этом выходе недостижим |
| `iface_*_medium` | `ethernet` предпочтительно | `wifi` → задержка будет менее предсказуемой |

### 1.2. Три дополнительные команды (короткие, но важные)

```bash
echo "$XDG_SESSION_TYPE"                     # ждём: wayland
gdbus call --session \
  --dest org.gnome.Mutter.ScreenCast \
  --object-path /org/gnome/Mutter/ScreenCast \
  --method org.freedesktop.DBus.Properties.Get \
  org.gnome.Mutter.ScreenCast Version        # ждём: (<4>,)

# если element_vah264enc = yes — покажите свойства энкодера (нужно для этапа 2):
gst-inspect-1.0 vah264enc | sed -n '1,40p'
```

Если `vainfo` установлен:

```bash
vainfo | grep -iE "Driver version|VAProfileH264"
```

### 1.3. Прислать

- `~/ss-host-report.txt`;
- вывод трёх команд из 1.2 (и `gst-inspect-1.0 vah264enc`, если элемент есть).

## 2. Windows-клиент (Windows 10 Lite) + монитор Harper

### 2.1. Взять `.exe` из артефакта CI

В GitHub Actions откройте успешный прогон workflow `ci`, job
`windows / msvc static crt`, артефакт `second-screen-probe-windows-x86_64`,
скачайте и распакуйте `second-screen-probe.exe`.

Предупреждения, которые ожидаемы и не являются ошибкой сборки:

- SmartScreen: «Windows защитила ваш компьютер» → «Подробнее» → «Выполнить в любом
  случае» (exe не подписан);
- антивирус может пометить свежесобранный бинарник — это ложное срабатывание,
  исходники и workflow в репозитории.

### 2.2. Запустить

```cmd
cd %USERPROFILE%\Downloads
second-screen-probe.exe --report-file ss-client-report.txt
type ss-client-report.txt
```

или из PowerShell:

```powershell
.\second-screen-probe.exe --report-file .\ss-client-report.txt
Get-Content .\ss-client-report.txt
```

Ожидаемо: код возврата 0 и отчёт с разделами `system`, `media_foundation`,
`d3d11`, `displays`, `network`.

### 2.3. На что я буду смотреть

| Поле | Ожидание | Если иначе |
| --- | --- | --- |
| `os_name` | `Windows 10 (build < 22000)` | иначе уточним версию |
| `mfstartup` | `ok` | ошибка → Media Foundation вырезан, нужен план Б |
| `h264_decoder_count` | ≥ 1 | `0` → встроенного H.264-декодера нет (N-издание/урезанная сборка) |
| `h264_hardware_decoder_count` | ≥ 1 на дискретной/встроенной GPU | `0` → только программное декодирование |
| `decoder_N_d3d11_aware` | `yes` у аппаратного | `no` → DXVA не будет, вывод через системную память |
| `adapter_N_d3d11_video_device` | `yes` | `no` → аппаратное декодирование невозможно даже при наличии MFT |
| `monitor_N_supports_1920x1080_60` | `yes` у Harper | `no` → 60 Гц на этом мониторе недостижимы, обсуждаем режим |
| `monitor_N_primary` | один `yes` | — |

### 2.4. Прислать

- `ss-client-report.txt`.

Если `.exe` не запускается — пришлите текст ошибки и вывод `cmd /c ver`.

## 3. Что я сделаю по результатам

1. Зафиксирую в `docs/STATUS.md` фактические возможности обеих машин.
2. Выберу декодер: аппаратный DXVA через D3D11, или программный MF, или
   встроенный софт-декодер, если MF-декодера нет.
3. Выберу энкодер на хосте: `vah264enc` (если VA-API рабочий) или `x264enc` с
   конкретным `speed-preset`; оба варианта всё равно проверяются пробным
   кодированием на этапе 2.
4. Только после этого начну этап 1 (клиент без сети).

## 4. Приёмка этапа 0

- [ ] CI зелёный на Linux (fmt, clippy, тесты, probe, тесты скрипта,
      кросс-проверка Windows-кода).
- [ ] CI зелёный на Windows (MSVC, статический CRT, `.exe` в артефакте).
- [ ] Присланы `ss-host-report.txt` и `ss-client-report.txt`.
- [ ] Присланы три коротких вывода из 1.2.
- [ ] По отчётам понятно, какой декодер и энкодер выбираем.
