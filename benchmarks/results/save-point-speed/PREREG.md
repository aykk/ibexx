# Harness overhead per step: pre-registration (2026-12-06, before any run)

Question: how much wall time does the harness itself add to one model step, from (1) taking a save
point before the first change of the step and (2) writing the conversation file before the request?

Metric: milliseconds per operation, 5 runs each, min / median / max reported. Release build.
Cases:
- A. save point of this repo's working tree (as `ibexx run` takes it: ignored files not tracked)
- B. save point of a made-up tree: 20,000 files, 20 KB each (400 MB), nothing changed between runs
- C. save point of tree B after 1 file changed
- D. writing a conversation of 200 messages with 10 pictures of 1 MB (base64) to disk

Pass bar (no change needed): every case under 100 ms median.
Failure: any case over 500 ms median. Then: change it, and require at least 5x faster on case B and C
with byte-identical save point ids, and no test failing.
Between 100 and 500 ms: report, no change.

Prediction: A 100-300 ms, B 2-6 s (fail), C the same as B (fail), D 30-80 ms (pass).
Noise: the spread of the 5 runs. A difference inside it is no difference.
Hardware: this Windows 11 machine, NTFS, real-time virus scan on.

## Run 1, before any change (commit 305aaf6, release build, 5 runs each, measured)
- A repo save point: 179, 16, 14, 15, 16 ms. median 16. PASS (prediction 100-300 was too high).
- B 20k files, nothing changed: 1842, 1658, 1664, 1639, 1691 ms. median 1664. FAIL (over 500).
- C 20k files, 1 changed: 1687, 1693, 1679, 1685, 1675 ms. median 1685. FAIL.
- D conversation with 10 pictures (14 MB): 14, 15, 15, 16, 16 ms. median 15. PASS.
- Not a registered case, seen while setting up B: the first save point of the 20k new files took 250,948 ms.

## Case E, registered after run 1 and before any run of it (exploratory finding made into a test)
Question: how long does the first save point of a project take, when every file is new to the store?
Case E: 5,000 new files of 20 KB, first save point, a fresh tree each run, 2 runs before and 2 after.
Bar for a change to count: at least 3x faster, same save point id.
Prediction: before about 60 s (12.5 ms a file, from the one number above); after 4-6x faster with files stored on several threads.

## The change to test
1. A file whose size and modified time are what they were when it was last hashed is not hashed again,
   unless it was modified within 2 s of that hashing (the rule git uses for its index). On unix the
   inode change time must match too.
2. Files are hashed and stored on several threads.
Required: B and C at least 5x faster, B's id unchanged (605795eb810b), every test passing.

## Run 2, case E before the change (commit 305aaf6, measured)
- E first save point of 5000 new files: 57,415 and 58,724 ms. Prediction (about 60 s) held.

## Run 3, after the change (branch perf/save-points, release build, same machine, measured)
- A repo save point: 50, 3, 3, 3, 3 ms. median 3 (was 16).
- B 20k files, nothing changed: 307, 59, 59, 60, 57 ms. median 59 (was 1664): 28x. id 605795eb810b, unchanged.
  The first of the five is slower by design: files made within 2 s of their hashing are hashed once more.
- C 20k files, 1 changed: 88, 67, 70, 80, 80 ms. median 80 (was 1685): 21x. id 9dc7d957ba96, unchanged.
- D conversation with 10 pictures: 14, 15, 15, 15, 15 ms. median 15 (was 15). Not touched.
- E first save point of 5000 new files: 5,462 and 8,584 ms (was 57,415 and 58,724): 6.7x to 10.5x. id unchanged.
  The two runs differ by 3 s, more than before; both are far past the 3x bar. Prediction was 4-6x.
- Not a registered case: the first save point of the 20k new files took 22,497 ms (was 250,948), one run each.

Verdict: the bars are met (B and C at least 5x, E at least 3x, ids identical, 307 tests on Windows and 333
on Linux passing). Not measured: Linux and Mac timings, a real repository of that size, a disk without a
virus scan.
Commands: `cargo build --release && target/release/perf.exe abde` in this folder, with `ibexx` at the commit named.
