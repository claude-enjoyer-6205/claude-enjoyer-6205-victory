# Audio dropouts on small CPUs (4 cores, Steam Deck class)

A 16-core APU limited to 4 cores / 8 threads at 3.0 GHz and its GPU to
1.6 GHz, to stand in for a Steam Deck class machine, the game at ~13-15 fps
at a fixed scene in the city (`VICTORY_BENCH_STILL=1`, the Steam Deck
profile's settings, a 12 GB memory cap): the sound cut out several times a
second. On all 32 threads it did not.

## How it was measured

- The game's own PipeWire/Pulse stream (not the sink) recorded for 90 s in
  the world with `parec --monitor-stream=<sink-input>`; gaps = runs of
  exact-zero samples of 10 ms or more (all were 10-30 ms: whole 10 ms
  blocks), cross-checked with `ffmpeg -af silencedetect=noise=-60dB:d=0.010`
  (same counts). The world's ambience is continuous: a real stream has no
  digital zeros.
- `audio:` line every 10 s (`modules::audio::stats`): the title's takes from
  XMA rings, rings found empty or left empty and how late refilled, XMA
  inputs that ran out and came back, decoder passes and gaps; with
  `VICTORY_AUDIO_HOST_WRAP=1` (or `audio_buffer_ms` > 0) also the host side
  (`modules::audio::host`): blocks the title wrote, how many were all zeros,
  how many went into an empty buffer, the least queued.
- Wine's pulse underflows: `WINEDEBUG=-all,warn+pulse`, "Underflow" lines in
  `proton.log`.
- Per-thread run / run-queue wait from `/proc/<pid>/task/*/schedstat`.

## What it was

1. Not our XMA decoder. It waits in the run queue (~250 ms/s of 450
   passes), but the title never found a ring empty (`empty 0.00/s`), a
   drained ring was refilled within 10 ms all but a few times in 10 s, and no
   input ran out to come back later.
2. Not the host output. fmod opens a shared, event-driven WASAPI stream
   asking for 10 ms (Wine makes it 30 ms) and writes one 480-frame block per
   event, 100 a second, without looking at the padding. The buffer was found
   empty before a write ~0 times a second; pulse underflows ~20 per run.
   A longer buffer (`audio_buffer_ms` 80: Wine gave 80 ms) and topping the
   queue up to 50 ms changed nothing; `PULSE_LATENCY_MSEC=60` made it worse
   (1344 gaps/min, all 15 ms or longer).
3. **The title's mix itself**: 13-16 of fmod's 100 blocks a second were all
   zeros. Its mixer thread makes blocks ahead of the writer, and when it has
   not run in time the writer sends silence. Windows thread priorities do
   not reach Linux under Wine (every thread of the process is nice 0; the
   title's TIME_CRITICAL, our HIGHEST are no-ops), so on 8 busy hardware
   threads the title's mixer competes equally with ~80 threads of ours and
   the drivers'.

Proof in one run (exp1): `renice +10` from outside on every `victory-*`,
`vkd3d*`, `WSI*`, `mapping*` thread 70 s into the world: all-zero blocks 17-22/s
before, 3-7/s after, frame time unchanged.

## The fix

`runtime_nice` (`VICTORY_RUNTIME_NICE`, default `auto`: 19 with 8 logical processors or fewer, else 0; restart;
`modules/audio/first.rs`): under Wine, a native shell loop started through
ntdll's `__wine_unix_spawnvp` (a raw system call from PE code could be taken
by Proton's syscall dispatch for an NT one) renices, every 2 s, each thread
of the game process still at nice 0, but the title's (`title-*`, `main`),
Wine's audio feeder (`audio_client*`) and our XMA decoder. The shell finds
the process as its parent: `Z:\proc\self` opened from a Wine process is
the wineserver's (the first version reniced the wineserver).

| run | runtime_nice | gaps >= 10 ms / min | all-zero blocks / s | median ms/frame (world, last 20) |
|---|---|---|---|---|
| nb1 | 0 | 754 | 14-16 | 65.7 |
| nb2 | 0 | 712 | 12.5-15.6 | 63.4 |
| nf1 | 10 | 315 | 2.9-3.6 | 65.1 |
| nf2 | 10 | 170 | 2.8-3.7 | 64.9 |
| n19 | 19 | 102 | 1.6-2.6 | 65.6 |
| n19b | 19 | 64 | 1.0-1.8 | 63.7 |
| auto1 | auto (picked 19: 8 processors) | 84 | 0.9-2.0 | 62.7 |

19 is what `auto` picks on 8 logical processors or fewer (not on a bigger
desktop, where other programs would then outrank our threads; unmeasured): dropouts 712-754 a minute without it, 64-102 with it
(~9x fewer, those left are single 10 ms blocks); median frame 64.6 ms
(nb1, nb2) against 64.65 (n19, n19b). The rest is the title's mixer
competing with the title's own threads, which stay at nice 0.

Earlier runs of the same build without it (with the variants of 2. above)
gave 966 to 1239 gaps a minute.

## Also in the tree, off

- `audio_ahead_ms` (0): XMA voices decoded ahead of their rings and refilled
  on the title's take, from its thread. No gain (the rings never ran dry) and
  37% of what it decoded ahead was never played (voices disabled with samples
  left): +100-170 ms/s of decoding on the busy cores.
- `audio_buffer_ms` (0): lengthens the title's shared-mode WASAPI buffer and
  sets its event again after each block while less than that is queued.
  No gain measured (the host buffer was not what ran dry).
- The XMA decoding thread asks for THREAD_PRIORITY_HIGHEST (a no-op on Wine).
