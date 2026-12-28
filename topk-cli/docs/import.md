# Import batch size and concurrency

The goal is to sustain near-peak throughput with as few bytes in flight as
possible. Choose a batch size for efficient transport. During the import,
adjust only the window. It limits how many bytes the CLI can have in flight.

This is a proposal. The [current CLI](../README.md#import) targets 1 MiB per
batch. In automatic mode it starts with one request and adjusts the
[number of concurrent requests](../src/import/run/window.rs).

## How much work needs to be in flight?

Suppose the goal is 300 MiB/s. If each request takes 2 seconds to acknowledge,
the client needs about 600 MiB in flight. It can send 600 requests of 1 MiB
each or 75 requests of 8 MiB each. Both carry the same amount of data.

| Symbol | Meaning | Proposed starting point |
| --- | --- | --- |
| B | Target size of one request | 1 MiB |
| M | Budget for buffered document bytes in automatic mode | 1 GiB |
| W | Window for bytes in flight | 8 MiB initially (experimental) |
| T | Document bytes acknowledged per second | Measured |
| L | Mean time from sending a request to its acknowledgment | Measured |

For full batches in steady state without retries, the mean number of bytes
in flight is `T × L`. The client needs a window at least that large. With
whole batches, it needs about `ceil(T × L / B)` concurrent requests.

| Mean latency | Bytes in flight at 300 MiB/s | Requests at 1 MiB | Requests at 8 MiB |
| ---: | ---: | ---: | ---: |
| 100 ms | 30 MiB | 30 | 4 |
| 500 ms | 150 MiB | 150 | 19 |
| 1 s | 300 MiB | 300 | 38 |
| 2 s | 600 MiB | 600 | 75 |
| 5 s | 1,500 MiB | 1,500 | 188 |

At 5 seconds, even if all 1 GiB is in flight, throughput tops out at about
205 MiB/s. Larger batches alone cannot close that gap if latency stays the same.

## Choose the batch size

Each request has a fixed cost for work such as scheduling and dispatch.
Other costs, such as copying the payload, grow with the number of bytes.

```text
cost per byte ≈ fixed cost per request / B + variable cost per byte
```

Larger batches spread the fixed cost across more bytes. They also take
longer to fill and put more work into each retry. Choose the smallest batch
size near the throughput plateau. Keep it fixed for the import.

The [batcher](../src/import/run/input.rs) keeps whole documents together.
The last document can take a batch past its target. The CLI can also send
a partial batch to advance a checkpoint. Charge each batch for its actual
encoded document bytes.

## Adjust the window

Choose the initial window independently of the batch size. An 8 MiB window
can hold eight 1 MiB batches, two 4 MiB batches or one 8 MiB batch. If the
client always starts with one request, a larger batch also gives it more
bytes in flight on the first round. That can change how quickly it reaches
full speed.

For a fixed batch size and workload, aim for the smallest window that
sustains at least 95% of the throughput attainable within the budget.
The client does not know that peak in advance. It tries a different window
and compares acknowledged bytes per second across comparable periods.
Count each successful write once, regardless of how many attempts it took.

| Observation | Action |
| --- | --- |
| Ready requests wait for space in the window | Try a larger window. |
| A larger window adds little throughput | Restore the previous window. |
| A smaller window sustains nearly the same throughput | Keep the smaller window. |
| The API asks the CLI to slow down | Reduce the window immediately. Let active requests finish. |
| The source cannot keep the window full | Pause growth. |

Treat a request size error separately. Sending fewer requests at once
cannot make an individual request smaller.

Probe smaller windows even when every request succeeds. If capacity drops
from 300 to 30 MiB/s, a full 600 MiB window holds 20 seconds of work.
If 60 MiB sustains the same 30 MiB/s, the client can cut that to 2 seconds.
Waiting for a rejection would miss this case.

## Bound buffered work

In automatic mode, count each batch in exactly one state. Apply the budget
when buffering documents and the window when sending a batch.

```text
assembling + queued + waiting to retry + in flight ≤ M
W ≤ M
send if in flight + next batch ≤ W or no requests are in flight
```

When the budget fills, stop reading and send partial batches if needed to
make progress. During backoff, a [retry](../src/import/run/writes.rs) keeps
its buffered bytes but releases its space in the window. If the window
shrinks below the active payload, pause new sends until the work drains.
If one valid batch exceeds the window, let it run alone within the budget.

The budget covers encoded document bytes. Readers, decoded objects, copies
for retries and transport buffers also consume process memory. Measure peak
memory separately. A request count limit can still protect the client when
batches are tiny.

## CLI options

An explicit `-c` replaces automatic tuning with a fixed request limit.

| Option | Behavior |
| --- | --- |
| Neither flag | Use the default batch size and adjust the window. |
| `-b 4MiB` | Target 4 MiB per batch and adjust the window. |
| `-c 32` | Allow up to 32 concurrent requests at the default batch size. |
| `-c 32 -b 8MiB` | Allow up to 32 concurrent requests of about 8 MiB each. |

## Test the defaults

1. Compare 1, 2, 4, 8 and 16 MiB batches under steady conditions. Hold the
   byte window constant and measure the actual bytes in flight. Use the
   same complete files and reader count for each run. Record throughput,
   latency, retries, client CPU and peak memory.
2. With the chosen batch size, vary the fixed window. Find the smallest
   window that sustains 95% of the best observed throughput.
3. Compare automatic mode with that baseline. First start each batch size
   with one request. Then give each size the same initial byte window.
   Choose a window large enough for the largest batch in the comparison.
   Record time to reach the target, overall throughput and steady throughput
   separately.
4. Repeat from a cold start. Measure recovery after capacity increases and
   excess work in flight after capacity drops. Include a drop without rejections.
