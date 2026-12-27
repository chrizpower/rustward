# Rustward console design

**Accepted design rules.** These rules guide contributors who design, build, or
review the private web console. They describe how the console presents service
behavior to the administrator. The [architecture](ARCHITECTURE.md) describes service behavior.
The [glossary](GLOSSARY.md) defines the terms used in the console.

## Interaction

Each bold statement gives a principle. The instructions that follow state its
requirements. Examples illustrate possible wording or layouts.

- **Report the outcome of each action.** After admission, show the run number and
  current state. Show “Running” only after the program starts. For example,
  “Run #42 queued” confirms admission while the run waits for dispatch.
- **Name the action and its scope.** Identify what the control affects and
  explain its effect beside the control. For example, label the controls
  “Pause schedule” and “Pause dispatch.” Beside “Pause schedule,” the text
  “Queued runs can still start” explains the scope of the pause.
- **Keep dispatch and scheduling visible.** Put their independent controls
  together in the header on every page. Show the pause icon for Pause and the
  play icon for Resume. Use a neutral color for enabled controls and lavender
  for paused or blocked states. Show the reason when review or output capacity
  blocks dispatch.
- **Show schedules on Tasks.** Show the active count and earliest due time
  in local time. Distinguish a global pause from an individual pause and a
  task without a schedule. Expand the summary to show each schedule link,
  UTC cron expression, and individual pause or resume control.
- **Put the next decision first.** In run history, show the task, run number,
  state, and time. Identify runs that need review. Show each timestamp in
  local time without the UTC offset. Show the exact UTC time on hover.
  Show the task snapshot, submitted inputs and run output in run details. Show duration first and queue time separately. Keep the full run ID,
  branch, commit, and Python environment version in a collapsed **Details**
  panel. Give Queue its own link in the main
  navigation so the administrator can see which runs are waiting for dispatch.
- **Search the full list.** On Runs, Queue, Tasks and Schedules, apply filters
  and sorting before pagination. Show the matching count and offer 25, 50 or
  100 rows per page. Keep filters, sort order, page and task view in the URL.
  Restore the list position when the administrator returns from details.
  Keep column headings visible while scrolling.
- **Find a run from an alert.** In Runs, enter a run number or full run ID
  and press Enter to open it. Exact lookup ignores the other filters.
  Queue limits lookup to queued runs. **Failed** groups failure, timeout
  and interruption for filtering. Keep the actual result on each row.
  Date filters use the latest event and include both local dates.
- **Show recent activity.** The detailed and compact Tasks views link to
  task history and the latest retained run by admission order. Use individual
  settings for the schedule pause filter. Show skipped occurrences and
  gaps for the last seven days. Use the email alert criteria for gaps.
- **Show task definitions by purpose.** Group execution settings, timing,
  arguments and inputs. Show arguments in order and let the
  administrator open the declared input for a reference. Mark timing values
  that match the schema default.
- **Use consistent controls and language.** Use the same state labels in list
  and detail views. Use sentence case for controls. Follow IBM Carbon
  patterns for tables and forms. Use **Retry submission** for the same request
  key. **Run again** means requesting a new run. Distinguish the run phase
  from the result, and run output from service logs.
- **Help the administrator correct errors.** Keep entered values after a
  validation error. Identify each field that needs a correction and explain
  which values it accepts. When several fields need changes, link to each
  field from an error summary.

## Visual style

Use restrained neo-brutalism. Give the screen a clear frame and keep repeated
data easy to scan.

- Support light and dark modes on every console screen. Use Porcelain in
  light mode with cool off-white surfaces and dark blue-gray text. Use
  Blue-gray in dark mode with dark blue-gray surfaces and light text. Keep
  the meaning of each state color consistent.
- Keep the theme switch at the right edge of the header. Use a sun, monitor,
  and moon for Light, System, and Dark. Highlight the selected icon and give
  each option an accessible name. Match the height of the dispatch control and
  the theme switch.
- Use square corners in both modes. Put a
  strong outer border around a table and thin dividers between rows. Align
  values within each column and use a consistent spacing scale.
- Use bold sans serif headings and regular sans serif labels. Use monospace
  for run numbers, run IDs, timestamps, and command output.
- Give one primary action visual emphasis. For example, use a blue “Submit
  run” button with a small hard offset shadow that closes when pressed.
  Keep panels and state labels flat.
- Use lavender for conditions that need attention and red for failures or
  destructive actions. Use pale lavender with dark purple text in light mode
  and a deep purple surface with light lavender text in dark mode. Keep routine
  states neutral. Pair each state color with a text label.

## Accessibility and review

Use WCAG 2.2 Level AA as the accessibility target. Check text, controls,
state labels, and focus outlines for contrast in both modes. Make controls usable with a keyboard and give keyboard focus a
visible outline. Announce action results to assistive technology.

Review the Runs screen in both modes with dispatch paused and a run in the queue. Show
“Dispatch paused. Queued runs will wait.” once above the rows. Keep “Queued”
on the affected run. Check that the administrator can identify the run, tell
why it is waiting, and open its details with a keyboard.

## References

- [IBM Carbon data table guidelines](https://carbondesignsystem.com/components/data-table/usage/)
- [Nielsen’s usability heuristics](https://www.nngroup.com/articles/ten-usability-heuristics/)
- [GOV.UK error summary guidance](https://design-system.service.gov.uk/components/error-summary/)
- [Web Content Accessibility Guidelines 2.2](https://www.w3.org/TR/WCAG22/)
