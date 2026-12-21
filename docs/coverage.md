# Intervals.icu operation coverage

Generated from <https://intervals.icu/api/v1/docs> (OpenAPI 3.0.1, API v1.0.0).
Raw SHA-256: `e42e866b5eb5da6469c9c442c8abdc48112e48e9d4afeaa6dd572ce74ea743d9`.

121 paths, 154 operations, 126 schemas. **80 read**, **56 write**, **18 blocked**.
This is a reviewed contract, not live verification. Paths are relative to `/api/v1`.
The runtime uses only the embedded JSON; discovery includes blocked operations.
Search matches all whitespace-separated terms against IDs, tags, methods, paths,
access and local labels. Results are ordered by operation ID, with a zero-based
offset and 1–50 entries per page. Look up schemas by name or by local `$ref`.
The labels and access decisions are local; upstream documentation text is omitted.

## Access decisions

- `read`: reviewed GETs with no documented mutation. Sensitive results still require
  client redaction, including athlete API keys, invitation tokens and folder share tokens.
  `getAthlete` is a personal read; `getAthleteConnections` describes connection status.
- `write`: require write safeguards, including `calcDistanceEtc` (a recalculating GET).
  POST downloads/conversions also use this gate because they submit data, even where
  no persistent change is documented. `downloadWorkout` describes bearer-based athlete
  selection; for an explicit athlete see `downloadWorkoutForAthlete`.
- `blocked`: account or credential operations, multi-athlete account/plan access,
  sharing and visibility management (including folders and custom items), range-based
  event deletion and recursive folder deletion. `deleteEventsBulk` instead targets
  explicit IDs. For `deleteEvent` and `deleteWorkout`, never request `others=true`:
  that can cascade to related records.

Chat access management (`updateChatBlocked`) and sending or editing messages
(`sendMessage`, `updateMessage`, including coaching requests and answers) are blocked.
`listChats`, `listMessages` and `showChat` are reads. `deleteMessage` and
`updateLastSeenMessageId` are guarded writes.

## Contract caveats

- Templates attach `{ext}` or `{format}` directly, **not** `.{ext}`. For JSON/CSV
  endpoints the required path placeholder represents an empty suffix for JSON or `.csv`
  for CSV. Workout file paths use a dotted extension like `.zwo`, `.mrc`, `.erg` or
  `.fit`. `listEvents` uses path `format` and a separate query `ext` for embedded workout
  conversion. That query and the ZIP export's `ext` use undotted names.
- `oldest`/`newest` generally use local ISO dates. `listActivities` requires `oldest`;
  `createEvent` requires `upsertOnUid` even for a simple create. `findBestEfforts` requires
  at least one of `duration` (seconds) or `distance` (meters), though each is individually
  optional. Strava records can be empty stubs.
- Several arrays (e.g. `fields` and calendar `category`) use comma-separated values.
  `getActivities` declares an array in the path. Query serialization of `ActivityFilter`
  objects is unclear: omit advanced filters unless verified. For the three athlete
  curve endpoints only, `f1`, `f2`, `f3` are normalized to optional: the source marks
  them required but describes conditional comparisons.
- **Experimental multipart**: the six marked operations require a binary `file` part.
  All declare it under JSON; only three also list an empty multipart media type.
  The catalog retains original media types and sets `multipart: true`; an absent body
  `required` defaults to false in OpenAPI but does not make the file optional.
- Response shapes reflect documented success or default results. `getActivity` uses a
  default `oneOf`; empty response metadata does not rule out files or other content.
  Schemas show field types, not a guarantee every field is writable or sufficient.

## Offline update process

1. Supply a local, unmodified copy of the public JSON from the URL above. No credentials
   or athlete data are needed. With dependencies cached, set `CARGO_NET_OFFLINE=true`.
   Check the pin and generated files without writing:
   `cargo run --example refresh_catalog -- /path/to/openapi.json --check`.
2. For drift, compare the raw contracts before changing anything: review paths, methods,
   side effects, secrets, parameters, body and response types, and the exceptions above.
   Review each entry of `REVIEWED` in `examples/refresh_catalog.rs`; unreviewed IDs,
   duplicates, removals and changed methods stop generation. Block uncertain operations.
3. Only after review, update the raw SHA-256 in `examples/refresh_catalog.rs` and
   `src/catalog.rs` tests, adjust invariants and run
   `cargo run --example refresh_catalog -- /path/to/openapi.json`. Review the generated
   diff, rerun with `--check` and run `cargo test --all-targets`. Commit the compact
   catalog and coverage together, not the upstream document.

## Operations

| Operation ID | Access | Method | Path | Label |
| --- | --- | --- | --- | --- |
| `applyCurrentPlanChanges` | write | PUT | `/athlete/{id}/apply-plan-changes` | Sync plan changes to calendar |
| `applyPlan` | write | POST | `/athlete/{id}/events/apply-plan` | Apply plan to calendar |
| `calcDistanceEtc` | write | GET | `/athlete/{id}/gear/{gearId}/calc` | Recalculate gear statistics |
| `checkMerge` | read | GET | `/athlete/{id}/routes/{route_id}/similarity/{other_id}` | Route similarity |
| `createCustomItem` | blocked | POST | `/athlete/{id}/custom-item` | Create custom item |
| `createEvent` | write | POST | `/athlete/{id}/events` | Create calendar event or planned workout |
| `createFolder` | blocked | POST | `/athlete/{id}/folders` | Create library folder or plan |
| `createGear` | write | POST | `/athlete/{id}/gear` | Add gear or component |
| `createManualActivity` | write | POST | `/athlete/{id}/activities/manual` | Log manual activity |
| `createMultipleEvents` | write | POST | `/athlete/{id}/events/bulk` | Bulk calendar event creation or upsert |
| `createMultipleManualActivities` | write | POST | `/athlete/{id}/activities/manual/bulk` | Bulk manual activity upsert |
| `createMultipleWorkouts` | write | POST | `/athlete/{id}/workouts/bulk` | Bulk library workout creation |
| `createReminder` | write | POST | `/athlete/{id}/gear/{gearId}/reminder` | Add gear reminder |
| `createSettings` | write | POST | `/athlete/{athleteId}/sport-settings` | Create sport settings |
| `createWorkout` | write | POST | `/athlete/{id}/workouts` | Add library workout |
| `deleteActivity` | write | DELETE | `/activity/{id}` | Remove activity |
| `deleteCustomItem` | write | DELETE | `/athlete/{id}/custom-item/{itemId}` | Remove custom item |
| `deleteEvent` | write | DELETE | `/athlete/{id}/events/{eventId}` | Remove calendar event by ID |
| `deleteEvents` | blocked | DELETE | `/athlete/{id}/events` | Delete calendar events by date range |
| `deleteEventsBulk` | write | PUT | `/athlete/{id}/events/bulk-delete` | Delete selected calendar events by ID |
| `deleteFolder` | blocked | DELETE | `/athlete/{id}/folders/{folderId}` | Delete folder and all workouts |
| `deleteGear` | write | DELETE | `/athlete/{id}/gear/{gearId}` | Remove gear or component |
| `deleteIntervals` | write | PUT | `/activity/{id}/delete-intervals` | Remove selected activity intervals |
| `deleteMessage` | write | DELETE | `/chats/{id}/messages/{msgId}` | Remove chat message |
| `deleteReminder` | write | DELETE | `/athlete/{id}/gear/{gearId}/reminder/{reminderId}` | Remove gear reminder |
| `deleteSettings` | write | DELETE | `/athlete/{athleteId}/sport-settings/{id}` | Remove sport settings |
| `deleteTombstone` | write | DELETE | `/activity/{id}/tombstone` | Remove activity tombstone |
| `deleteWorkout` | write | DELETE | `/athlete/{id}/workouts/{workoutId}` | Remove library workout by ID |
| `disconnectApp` | blocked | DELETE | `/disconnect-app` | Disconnect app authorization |
| `downloadActivitiesAsCSV` | read | GET | `/athlete/{id}/activities.csv` | Activities CSV export |
| `downloadActivityFile` | read | GET | `/activity/{id}/file` | Original activity file |
| `downloadActivityFitFile` | read | GET | `/activity/{id}/fit-file` | Generated activity FIT |
| `downloadActivityFitFiles` | write | POST | `/athlete/{id}/download-fit-files` | Activity FIT archive |
| `downloadActivityGpxFile` | read | GET | `/activity/{id}/gpx-file` | Generated activity GPX |
| `downloadWorkout` | write | POST | `/download-workout{ext}` | Convert workout for token holder |
| `downloadWorkoutForAthlete` | write | POST | `/athlete/{id}/download-workout{ext}` | Convert workout for athlete |
| `downloadWorkout_1` | read | GET | `/athlete/{id}/events/{eventId}/download{ext}` | Planned workout file |
| `downloadWorkouts` | read | GET | `/athlete/{id}/workouts.zip` | Calendar workout ZIP archive |
| `duplicateEvents` | write | POST | `/athlete/{id}/duplicate-events` | Copy calendar events |
| `duplicateWorkouts` | write | POST | `/athlete/{id}/duplicate-workouts` | Copy plan workouts |
| `findBestEfforts` | read | GET | `/activity/{id}/best-efforts` | Best efforts (at least one of duration or distance required) |
| `getActivities` | read | GET | `/athlete/{athleteId}/activities/{ids}` | Activities by ID list |
| `getActivity` | read | GET | `/activity/{id}` | Activity with optional intervals |
| `getActivityHRCurve` | read | GET | `/activity/{id}/hr-curve{ext}` | Activity heart rate curve |
| `getActivityMap` | read | GET | `/activity/{id}/map` | Activity map and bounds |
| `getActivityPaceCurve` | read | GET | `/activity/{id}/pace-curve{ext}` | Activity pace curve |
| `getActivityPowerCurve` | read | GET | `/activity/{id}/power-curve{ext}` | Activity power curve |
| `getActivityPowerSpikeModel` | read | GET | `/activity/{id}/power-spike-model` | Power spike detection model |
| `getActivitySegments` | read | GET | `/activity/{id}/segments` | Activity segments |
| `getActivityStreams` | read | GET | `/activity/{id}/streams{ext}` | Activity data streams |
| `getActivityWeatherSummary` | read | GET | `/activity/{id}/weather-summary` | Activity weather summary |
| `getAthlete` | read | GET | `/athlete/{id}` | Athlete with sport settings and custom items |
| `getAthleteConnections` | read | GET | `/athlete/{id}/connections` | Device and app connection status |
| `getAthleteMMPModel` | read | GET | `/athlete/{id}/mmp-model` | Workout mean maximal power model |
| `getAthleteProfile` | read | GET | `/athlete/{id}/profile` | Athlete profile |
| `getAthleteRoute` | read | GET | `/athlete/{id}/routes/{route_id}` | Route details and optional path |
| `getAthleteSummary` | read | GET | `/athlete/{id}/athlete-summary{ext}` | Followed athlete summaries |
| `getAthleteTotals` | read | GET | `/athlete/{id}/totals` | Grouped activity and wellness statistics |
| `getAthleteTrainingPlan` | read | GET | `/athlete/{id}/training-plan` | Assigned training plan |
| `getCustomItem` | read | GET | `/athlete/{id}/custom-item/{itemId}` | Custom item details |
| `getForecast` | read | GET | `/athlete/{id}/weather-forecast` | Weather forecast |
| `getGapHistogram` | read | GET | `/activity/{id}/gap-histogram` | Grade adjusted pace histogram |
| `getHRHistogram` | read | GET | `/activity/{id}/hr-histogram` | Heart rate histogram |
| `getHRTrainingLoadModel` | read | GET | `/activity/{id}/hr-load-model` | Heart rate training load model |
| `getIntervalStats` | read | GET | `/activity/{id}/interval-stats` | Statistics for activity segment |
| `getIntervals` | read | GET | `/activity/{id}/intervals` | Activity intervals and groups |
| `getPaceHistogram` | read | GET | `/activity/{id}/pace-histogram` | Pace histogram |
| `getPowerHRCurve` | read | GET | `/athlete/{id}/power-hr-curve` | Athlete power vs heart rate curve |
| `getPowerHistogram` | read | GET | `/activity/{id}/power-histogram` | Power histogram |
| `getPowerVsHR` | read | GET | `/activity/{id}/power-vs-hr{ext}` | Activity power vs heart rate |
| `getRecord` | read | GET | `/athlete/{id}/wellness/{date}` | Daily wellness record |
| `getSFTAnalysis` | read | GET | `/activity/{id}/sft-analysis` | Submaximal fatigue test analysis |
| `getSettings` | read | GET | `/athlete/{id}/settings/{deviceClass}` | Display settings by device class |
| `getSettings_1` | read | GET | `/athlete/{athleteId}/sport-settings/{id}` | Sport settings by ID or activity type |
| `getSharedEvent` | read | GET | `/shared-event/{id}` | Shared event or race details |
| `getTimeAtHR` | read | GET | `/activity/{id}/time-at-hr` | Time at heart rate |
| `getWeatherConfig` | read | GET | `/athlete/{id}/weather-config` | Weather forecast preferences |
| `importWorkoutFile` | write | POST | `/athlete/{id}/folders/{folderId}/import-workout` | Import workout file into library (experimental multipart) |
| `listActivities` | read | GET | `/athlete/{id}/activities` | Activities by date range |
| `listActivitiesAround` | read | GET | `/athlete/{id}/activities-around` | Activities near another activity |
| `listActivityHRCurves` | read | GET | `/athlete/{id}/activity-hr-curves{ext}` | Heart rate curves across activities |
| `listActivityMessages` | read | GET | `/activity/{id}/messages` | Activity comments |
| `listActivityPaceCurves` | read | GET | `/athlete/{id}/activity-pace-curves{ext}` | Pace curves across activities |
| `listActivityPowerCurves` | read | GET | `/athlete/{id}/activity-power-curves{ext}` | Power curves across activities |
| `listActivityPowerCurves_1` | read | GET | `/activity/{id}/power-curves{ext}` | Power curves by activity stream |
| `listAthleteHRCurves` | read | GET | `/athlete/{id}/hr-curves{ext}` | Athlete best heart rate curves |
| `listAthletePaceCurves` | read | GET | `/athlete/{id}/pace-curves{ext}` | Athlete best pace curves |
| `listAthletePowerCurves` | read | GET | `/athlete/{id}/power-curves{ext}` | Athlete best power curves |
| `listAthleteRoutes` | read | GET | `/athlete/{id}/routes` | Routes with activity counts |
| `listAthletes` | blocked | GET | `/athletes` | Followed or coached athletes |
| `listChats` | read | GET | `/athlete/{id}/chats` | Recent chats and groups |
| `listCustomItems` | read | GET | `/athlete/{id}/custom-item` | Custom charts and fields |
| `listEvents` | read | GET | `/athlete/{id}/events{format}` | Calendar events and planned workouts |
| `listFitnessModelEvents` | read | GET | `/athlete/{id}/fitness-model-events` | Fitness model changes |
| `listFolderSharedWith` | blocked | GET | `/athlete/{id}/folders/{folderId}/shared-with` | Folder sharing recipients |
| `listFolderWorkouts` | read | GET | `/athlete/{id}/folders/{folderId}/workouts` | Workouts in library folder |
| `listFolders` | read | GET | `/athlete/{id}/folders` | Library folders and plans |
| `listGear` | read | GET | `/athlete/{id}/gear{ext}` | Athlete gear and components |
| `listGroups` | read | GET | `/athlete/{id}/groups` | Athlete groups |
| `listMatchingActivities` | read | GET | `/athlete/{athleteId}/sport-settings/{id}/matching-activities` | Activities matching sport settings |
| `listMessages` | read | GET | `/chats/{id}/messages` | Chat message history |
| `listPaceDistances` | read | GET | `/pace_distances` | Pace curve distances |
| `listPaceDistancesForSport` | read | GET | `/athlete/{athleteId}/sport-settings/{id}/pace_distances` | Sport pace and best effort distances |
| `listSettings` | read | GET | `/athlete/{athleteId}/sport-settings` | Athlete sport settings |
| `listTags` | read | GET | `/athlete/{id}/workout-tags` | Library workout tags |
| `listTags_1` | read | GET | `/athlete/{id}/event-tags` | Calendar event tags |
| `listTags_2` | read | GET | `/athlete/{id}/activity-tags` | Activity tags |
| `listWellnessRecords` | read | GET | `/athlete/{id}/wellness{ext}` | Wellness records by date range |
| `listWorkouts` | read | GET | `/athlete/{id}/workouts` | All library workouts |
| `markEventAsDone` | write | POST | `/athlete/{id}/events/{eventId}/mark-done` | Log planned workout as manual activity |
| `replaceActivityFile` | write | POST | `/activity/{id}/file` | Replace activity file and reprocess (experimental multipart) |
| `replaceGear` | write | POST | `/athlete/{id}/gear/{gearId}/replace` | Retire and replace gear component |
| `searchForActivities` | read | GET | `/athlete/{id}/activities/search` | Activity name or tag search summaries |
| `searchForActivitiesFull` | read | GET | `/athlete/{id}/activities/search-full` | Full activity name or tag search |
| `searchForFolders` | read | GET | `/folder-search` | Library folder and plan search |
| `searchForIntervals` | read | GET | `/athlete/{id}/activities/interval-search` | Activity search by interval criteria |
| `sendActivityMessage` | write | POST | `/activity/{id}/messages` | Post activity comment |
| `sendMessage` | blocked | POST | `/chats/send-message` | Send chat or coaching request |
| `shareFolderWithMe` | blocked | POST | `/athlete/{id}/folders/{folderId}/share-with-me` | Request library folder access |
| `showChat` | read | GET | `/chats/{id}` | Chat details |
| `showEvent` | read | GET | `/athlete/{id}/events/{eventId}` | Calendar event or planned workout details |
| `showWorkout` | read | GET | `/athlete/{id}/workouts/{workoutId}` | Library workout details |
| `splitInterval` | write | PUT | `/activity/{id}/split-interval` | Split activity interval |
| `updateActivity` | write | PUT | `/activity/{id}` | Edit activity |
| `updateActivityStreams` | write | PUT | `/activity/{id}/streams` | Edit activity streams from JSON |
| `updateAthlete` | blocked | PUT | `/athlete/{id}` | Modify athlete account |
| `updateAthletePlan` | write | PUT | `/athlete/{id}/training-plan` | Change assigned training plan |
| `updateAthletePlans` | blocked | PUT | `/athlete-plans` | Change plans for multiple athletes |
| `updateAthleteRoute` | write | PUT | `/athlete/{id}/routes/{route_id}` | Edit route |
| `updateChatBlocked` | blocked | PUT | `/chats/{id}/block` | Change chat access |
| `updateCustomItem` | blocked | PUT | `/athlete/{id}/custom-item/{itemId}` | Edit custom item and visibility |
| `updateCustomItemImage` | write | POST | `/athlete/{id}/custom-item/{itemId}/image` | Upload custom item image (experimental multipart) |
| `updateCustomItemIndexes` | write | PUT | `/athlete/{id}/custom-item-indexes` | Reorder custom items |
| `updateEvent` | write | PUT | `/athlete/{id}/events/{eventId}` | Edit calendar event or planned workout |
| `updateEvents` | blocked | PUT | `/athlete/{id}/events` | Change calendar event access by range |
| `updateFolder` | blocked | PUT | `/athlete/{id}/folders/{folderId}` | Edit library folder and visibility |
| `updateFolderSharedWith` | blocked | PUT | `/athlete/{id}/folders/{folderId}/shared-with` | Change library sharing recipients |
| `updateGear` | write | PUT | `/athlete/{id}/gear/{gearId}` | Edit gear or component |
| `updateInterval` | write | PUT | `/activity/{id}/intervals/{intervalId}` | Upsert activity interval |
| `updateIntervals` | write | PUT | `/activity/{id}/intervals` | Edit activity intervals |
| `updateLastSeenMessageId` | write | PUT | `/chats/{id}/messages/{msgId}/seen` | Mark chat messages seen |
| `updateMessage` | blocked | PUT | `/chats/{id}/messages/{msgId}` | Edit chat message or answer |
| `updatePlanWorkouts` | blocked | PUT | `/athlete/{id}/folders/{folderId}/workouts` | Change plan workout visibility by range |
| `updateReminder` | write | PUT | `/athlete/{id}/gear/{gearId}/reminder/{reminderId}` | Edit or snooze gear reminder |
| `updateSettings` | write | PUT | `/athlete/{athleteId}/sport-settings/{id}` | Edit sport settings |
| `updateSettingsMulti` | write | PUT | `/athlete/{athleteId}/sport-settings` | Edit multiple sport settings |
| `updateWeatherConfig` | write | PUT | `/athlete/{id}/weather-config` | Edit weather forecast preferences |
| `updateWellness` | write | PUT | `/athlete/{id}/wellness/{date}` | Edit daily wellness by date |
| `updateWellnessBulk` | write | PUT | `/athlete/{id}/wellness-bulk` | Bulk daily wellness update |
| `updateWellness_1` | write | PUT | `/athlete/{id}/wellness` | Edit wellness by date in body |
| `updateWorkout` | write | PUT | `/athlete/{id}/workouts/{workoutId}` | Edit library workout |
| `uploadActivity` | write | POST | `/athlete/{id}/activities` | Import activity file (experimental multipart) |
| `uploadActivityStreamsCSV` | write | PUT | `/activity/{id}/streams.csv` | Import activity streams CSV (experimental multipart) |
| `uploadWellness` | write | POST | `/athlete/{id}/wellness` | Import wellness CSV (experimental multipart) |
