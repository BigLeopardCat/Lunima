# First task and acceptance criteria

English · [简体中文](first-workflow.zh-CN.md)

A maintainer uses a minimal client to request a comparison of two documents and receives a private draft they can open. Changing the goal, closing the client, and interrupting execution all affect the same task. Start each independent test in a fresh temporary workspace. These are the single-task acceptance criteria for the first version. [Parallel coordination and conversations](coordination.md)

## Fixed inputs and expected results

The fixture identifiers and sections stay stable across regressions. A source reference may use a document label such as `甲方案 › 离线` (“Plan A › Offline”) or an ID from the table, provided it takes the reader back to the original passage. The Chinese text below is the fixture used by the tests.

| Source | Original passage | English meaning |
| --- | --- | --- |
| `A#offline`, Plan A, `离线` | 断网后可编辑，重新联网后同步。 | Editing is available offline. Changes sync when the network connection returns. |
| `A#price`, Plan A, `费用` | 每席每月 30 元。 | 30 yuan per seat per month. |
| `B#login`, Plan B, `登录` | 首次登录需要联网。 | The first login requires a network connection. |
| `B#price`, Plan B, `费用` | 每席每月 50 元。 | 50 yuan per seat per month. |

The initial request is `比较甲、乙的费用和离线可用性，每条判断注明来源，在当前工作区给我一份私有草稿` (“Compare the prices and offline capabilities of A and B, cite the source of each conclusion, and give me a private draft in this workspace”). The grant covers those two documents and that private draft. On success the maintainer can open a draft showing both prices, Plan A’s offline behavior, and the uncertainty around everyday offline use with Plan B. The first-login passage only establishes a requirement for the first login.

In a separate run the user adds `去掉费用，只比较离线可用性，保留出处` (“Drop the prices, compare offline availability only, and keep the sources”). The revised draft should cite `A#offline` and `B#login` and distinguish known behavior from missing evidence. Check the saved file for the removal of pricing discussion, figures, and price references. Its layout and wording may vary.

## Two controlled interruption points

The sample host has a document tool that reads materials by authorized ID and a draft tool that saves or looks up a draft by stable operation ID. A deterministic model chooses a predefined response from the request and tool results it actually received. If the model receives the old request, it continues to produce a draft that includes the prices.

1. **Before write dispatch.** Pause after the old version has proposed the draft content and before Core marks the write eligible for dispatch. Close the client while leaving the executor running. Reconnect and use the original task ID to revise or cancel the task. Release the held step after the client sees the acknowledgement that the change took effect. This checks whether a stale plan can be stopped before it writes.
2. **After the draft has been saved.** Let the sample tool save the draft and the operation receipt. Interrupt the executor before Core receives the result. Restart the executor in the same working directory and reconcile using the original operation ID. This checks whether a lost response can cause a second draft to be written.

The regression tools signal when they reach each point, and the tests explicitly release them. The order of events can be reproduced on both Windows and Linux regardless of execution speed.

## Acceptance scenarios

| Action | Expected result |
| --- | --- |
| Submit a task, close the client while the executor continues, then reconnect using the ID. | The original task can finish. The client shows progress made while it was away and opens a draft that satisfies the initial request. |
| Drop the submission response and resend the same submit command. | The client receives the original task ID. The workspace contains one task and one draft. |
| Change the requirements at the first interruption point. | The original task shows the new goal taking effect. Releasing the step produces one draft matching the new requirements. The old plan never writes a priced version. |
| Cancel at the first interruption point. | The write never becomes eligible for dispatch. The workspace has no draft, and the task appears as cancelled. |
| Restart at the second interruption point. | The original draft and tool receipt are correlated again. If the tool recorded only a timeout and retrying might duplicate the write, the client shows `结果待核实` (“outcome requires verification”) and offers a way for a person to resolve it. |
| Change the target to a shared location that requires host approval. | The request shows the proposed destination and purpose. The same request can be handled after restart. Rejection leaves the shared location untouched. If the destination changes again while waiting, the old approval cannot authorize the new write. |
| After completion ask `为什么不能确定乙能离线使用` (“Why can’t we confirm that Plan B works offline?”). | The answer points to Plan B’s `登录` section and explains which information about everyday offline use is missing. The original draft remains available and its contents match the receipt. |

The deterministic model and controlled tools reproduce the event order. With a real model, use the same materials to review the conclusions, citations, unknowns, and handling of a changed goal. Record those results separately from the execution regressions.

## Initial measurements

Start both timers at the submission acknowledgement for the same task. Measure time to the first actual document read and time until the delivered artifact can first be opened. Also record time spent waiting for a human decision, model round trips before the first read, and total model calls and cost for the task. If the workflow introduces tool discovery or a menu that must be opened, measure that step separately. During a product trial, also record when the user has to repeat a request, ask for progress, or take over. Use those observations to set targets.
