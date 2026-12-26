# Performance

Measured on one laptop: Windows 11, Core i5 of the 11th generation with 8 logical processors, NVMe SSD, 144 Hz
screen, plugged in. All files were made up by `fm-bench tree`. Release builds. Another computer gives other
numbers, so compare only what was measured on the same one.

A goal that was missed is marked as missed.

Measured on 2026-12-26 at commit `89b16c3`. Other programs kept the machine about 11 % busy meanwhile. "p95" is what
95 of 100 runs stayed within. 1 MB is 1,000,000 bytes.

## A folder of 100,000 files

| | Goal | Measured | |
| --- | --- | --- | --- |
| First part of the list read | | median 3.7 ms, p95 4.9 ms | |
| All names read | | median 92 ms, p95 107 ms | |
| Sorting by name | | median 78 ms, p95 81 ms | |
| Filtering by name | | median 8.5 ms, p95 10.3 ms | |
| First row on the screen, 3 runs | | 13.6 ms each | |
| Whole list on the screen, 3 runs | | 201, 215 and 242 ms | |
| Scrolling, 99 of 100 frames, 3 runs | 10.42 ms | 7.6 to 7.8 ms | met |
| Longest frame while scrolling, 3 runs | 50 ms | 8.0, 12.6 and 8.7 ms | met |
| Private memory | | median 30.1 MB, at most 30.2 MB | |
| Processor time while idle, one minute | 1 % of one core | 1.6 % from processor cycles, 2.5 % from clock ticks | **missed** |

The clock ticks of Windows are coarse for a window that rests, so the cycles are the better number. The idle cost
seems to come from GPUI, which wakes up at every refresh of the screen. That is not proven.

## Finding and copying, 10 runs each

| | Measured | Compared with | |
| --- | --- | --- | --- |
| Find by name in 100,000 files | first after 1.3 ms, all after 29 ms (p95 39 ms) | `dir /s`: 506 ms (p95 586 ms) | |
| Copy 10,000 files of 4 KB | median 3.1 s, p95 5.9 s | `robocopy /MT:16`: median 2.4 s, p95 3.9 s | 1.31 times as long, goal of 1.2 **missed** |

The two searches do not find the same: fm found 49,874 files and `dir` 27,657, most likely because fm ignores accents
when none are typed.

The first page of a PDF took 321 to 366 ms on 2026-12-25 and was not measured again. Memory and processor time
while a movie plays have not been measured.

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
