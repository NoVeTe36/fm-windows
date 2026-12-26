# Performance

Measured on one laptop: Windows 11, Core i5 of the 11th generation with 8 logical processors, NVMe SSD, 144 Hz
screen, plugged in. All files were made up by `fm-bench tree`. Release builds. Another computer gives other
numbers, so compare only what was measured on the same one.

A goal that was missed is marked as missed.

These numbers are from 2026-12-24, except the PDF page, which is from 2026-12-25. The new look, the preview pane,
the right-click menu and movies came later, and nothing has been measured again since.

## A folder of 100,000 files

| | Goal | Measured | |
| --- | --- | --- | --- |
| First part of the list read | | 0.5 ms | |
| All names read | | 47 ms, 104 ms at worst | |
| Sorting by name | | 77 ms | |
| Filtering by name | | 8.5 ms | |
| First row on the screen | | 15 to 17 ms | |
| Whole list on the screen | | 208 to 243 ms | |
| Scrolling, 99 of 100 frames | 144 Hz | 7.9 ms or less | |
| Private memory | | 30.2 MB | |
| Processor time while idle | 1 % of one core | 2.1 to 2.2 % | **missed** |

Scrolling while 10,000 files were being copied was smooth in one of two runs. In the other a frame took 35 ms.

The idle cost seems to come from GPUI, which wakes up at every refresh of the screen. That is not proven.

## Finding and copying

| | Measured | Compared with | |
| --- | --- | --- | --- |
| Find by name in 100,000 files | first after 0.9 ms, all after 136 ms | `dir /s`: 1,089 ms | |
| Copy 10,000 files of 4 KB | 3.1 s | `robocopy`: 2.1 to 2.3 s | goal of 1.2 times **missed** |
| First page of a PDF | 321 to 366 ms | | |

Not measured: memory and processor time while a movie plays.

## Measure it yourself

Leave mouse and keyboard alone meanwhile and keep the screen unlocked. The script makes its own files in the
temporary folder and deletes them at the end.

```
cargo build --locked --release -p fm-bench
cargo build --locked --release -p fm-app
copy target\release\fm.exe fm-plain.exe
cargo build --locked --release -p fm-app --features bench
scripts/measure.ps1 -Exe fm-plain.exe -BenchExe target/release/fm.exe -FmBench target/release/fm-bench.exe -Out results -RefreshHz 144
```
