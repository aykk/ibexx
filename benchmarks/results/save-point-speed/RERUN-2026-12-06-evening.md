# Re-run of the 20,000-file save point, for the figure on the website

Exploratory: no bar was set. Run on 2026-12-06 in the evening on main at 9874844 (after the hash cache moved to the person's folder and a save point began to keep permission bits), release build, scratchpad `perf.exe b`, this Windows 11 PC.

- made 20,000 files in 8.3 s
- first save point (stores every file): 24,978 ms
- nothing changed, five runs: 33,517, 69, 69, 82, 88 ms (median 82)
- one file changed, five runs: 86, 76, 72, 73, 73 ms (median 73)

Compared with the morning's run (59 ms and 80 ms medians): the steady state is 10 to 20 ms slower, inside what two runs of a day can differ by, and not measured for noise.

Not explained: the first "nothing changed" run took 33.5 s, longer than the first save point itself, so every file was read again once. Whether the morning's run did the same is not on record (medians were reported). To find out: why the second scan of a folder of fresh files misses for every file, and whether an old folder does it too.

## Follow-up, fixed before the run: why the second save point was slow

Question: on the save point taken straight after the first one of 20,000 fresh files, how many files are read again?
Metric: the store's own count of files it read to hash them (`files_hashed`), per save point, with the time.
What the code says (src/snapshot.rs, `scanned` and `TOO_FRESH`): a file modified less than 2 s before the scan that hashed it began is read again next time. The files are written over about 8 s, so about a quarter should fall in that window.
Prediction: about 4,000 to 6,000 files read again on the second save point, none from the third on.
Would count as a bug: all 20,000 read again, or any read again from the third save point on.
Command: scratchpad `perf.exe f`, release build, same PC.

Result of the follow-up (one run): made 20,000 files in 5.8 s. Save point 1: 22,266 ms, 20,000 files read. Save point 2: 37,831 ms, 5,203 files read. Save points 3 and 4: 83 and 64 ms, 0 files read. The prediction held (a quarter read again, none later).
Why 5,203 files took longer than 20,000: `scan` hands each thread one unbroken run of the listing (`files.chunks(part)`), and the files to read again are the last quarter of the listing, so two of the eight threads did all of it.

## The fix, with its bar fixed before the change

Two changes in `scan`: the threads take files from one shared list, and a file's "when it was hashed" is the moment before it is read, where it was the moment the whole scan began (still on the safe side of the two-second guard: a file is trusted only if it was modified two seconds or more before it was read).
Bar, same command, same PC, two runs: save point 2 at most 3,000 ms and at most 1,000 files read; save points 3 and 4 between 50 and 120 ms with 0 files read; save point 1 at most 27,000 ms (it was 22,266 and 24,978). All tests pass on Windows and Linux.
Fails if: save point 2 misses either figure, or a later save point reads a file.

Result of the fix, two runs of `perf.exe f` (release build, same PC, branch perf/second-save-point):
- run 1: made 20,000 files in 6.2 s. Save point 1: 23,109 ms, 20,000 read. Save point 2: 87 ms, 0 read. Save points 3 and 4: 61 and 61 ms, 0 read.
- run 2: made 20,000 files in 5.8 s. Save point 1: 22,566 ms, 20,000 read. Save point 2: 125 ms, 0 read. Save points 3 and 4: 62 and 61 ms, 0 read.
Every figure is inside the bar. Tests: 377 pass on Windows, 407 on Linux.
Not covered by a test of its own: no test could be built that makes one scan last two seconds. The evidence is this measurement.

## A page test that failed once (noted the same evening)

`a_pasted_screenshot_goes_with_the_message_and_can_be_taken_off_first` failed once on the Linux check of pull request 51 (`waiting` was 0, expected 1: the picture pasted while the agent worked was not on screen at the end), and passed when that check was run again. The pull request changed no page code. On Windows the test alone passed 30 of 30. A loop in WSL told nothing: there is no browser there, so every page test fails when one is required. Cause not found. The test waits at most 4 s for the picture to show (`until`), which a loaded runner could outlast.
