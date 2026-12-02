--[[ Train and apply without any dialogs.

Used by the menu actions (TrainProfile.lua, ApplyProfile.lua) and by the automation channel
(Automation.lua), so automated end-to-end tests run exactly the code a user triggers.
Every function returns a result table; dialogs are the caller's business.
Call only from an async task. ]]

local BridgeClient = require "BridgeClient"
local Fresh = require "Fresh"
local JobWait = require "JobWait"
local Log = require "Log"
local PhotoData = require "PhotoData"
local Retouch = require "Retouch"

local Actions = {}

Actions.MIN_TRAIN_PHOTOS = 3

local function formatText(formatType)
  if formatType == "raw" then return "RAW" end
  return LOC "$$$/Calotype/Format/Raster=JPEG/TIFF"
end

local function result(ok, title, text, level, extra)
  local r = extra or {}
  r.ok, r.title, r.text, r.level = ok, title, text, level or (ok and "info" or "critical")
  return r
end

--- Ready profiles from the server, sorted by name (for the menu and for automation).
--- Did the job fail for this reason? The failure code when the server gave one (newer
-- servers), else the old text match on the reason.
function Actions.failedFor(job, code, text)
  if type(job.failure_code) == "string" then return job.failure_code == code end
  return tostring(job.last_error):find(text, 1, true) ~= nil
end

function Actions.readyProfiles()
  local profiles, err = BridgeClient.profiles()
  if not profiles then return nil, err end
  local items = {}
  for _, p in ipairs(profiles) do
    if p.status == "ready" then
      items[#items + 1] = {
        title = string.format("%s  (%s, %s, v%s)", p.name, p.genre, formatText(p.format_type), tostring(p.version)),
        value = p.profile_id,
        profile = p,
      }
    end
  end
  table.sort(items, function(a, b) return a.title:lower() < b.title:lower() end)
  return items
end

--- Every profile the photographer has (any status; deleted ones the server no longer lists),
-- sorted by name — for "Manage profiles".
function Actions.allProfiles()
  local profiles, err = BridgeClient.profiles()
  if not profiles then return nil, err end
  local items = {}
  for _, p in ipairs(profiles) do
    items[#items + 1] = {
      title = string.format("%s  (%s, %s, %s)", p.name, p.genre, formatText(p.format_type), tostring(p.status)),
      value = p.profile_id,
      profile = p,
    }
  end
  table.sort(items, function(a, b) return a.title:lower() < b.title:lower() end)
  return items
end

--- Give a profile a new name. Returns the updated profile or nil, error.
function Actions.renameProfile(profileId, name)
  name = (name or ""):gsub("^%s+", ""):gsub("%s+$", "")
  if name == "" then return nil, LOC "$$$/Calotype/Train/NoName=Please enter a profile name." end
  return BridgeClient.updateProfile(profileId, { name = name })
end

--- Delete a profile: it disappears from Calotype's lists; the server keeps its data.
function Actions.deleteProfile(profileId)
  local ok, err = BridgeClient.deleteProfile(profileId)
  if not ok then return nil, err end
  return true
end

--- Stand-in for "no profile": the look comes only from the photos of the selection the
-- photographer already edited. File type: RAW if the selection has RAWs, else JPEG/TIFF.
function Actions.ownEditsProfile(photos)
  local formatType = "jpeg_tiff"
  for _, photo in ipairs(photos) do
    if PhotoData.formatType(photo:getRawMetadata("fileFormat")) == "raw" then formatType = "raw" break end
  end
  return { name = LOC "$$$/Calotype/Apply/OwnEdits=your edits", format_type = formatType, own_edits = true }
end

--- Train a profile from `photos` (their current develop settings are the target).
-- choice = { name, genre, colorType, basePreset, profileId, untouched, marker } (basePreset: a
-- look, see LookPresets.lua; profileId: retrain that profile; untouched: Lightroom key -> a
-- preset's placeholder; marker: how the photographer marks accepted photos, see Markers.lua —
-- the photos carrying it are sent as accepted, and the profile keeps the marker).
function Actions.train(photos, choice, progress)
  local reg, regErr = JobWait.registerPhotos(photos, progress)
  if not reg then
    if regErr == "canceled" then return result(false, "Calotype", regErr, "info", { canceled = true }) end
    return result(false, "Calotype", regErr)
  end
  if reg.formats.raw and reg.formats.jpeg_tiff then
    return result(false, LOC "$$$/Calotype/Train/MixedTitle=Mixed file types",
      LOC "$$$/Calotype/Train/Mixed=Please train RAW photos and JPEG/TIFF photos as separate profiles.", "warning")
  end
  if #reg.uuids < Actions.MIN_TRAIN_PHOTOS then
    return result(false, LOC "$$$/Calotype/Train/NotEnoughTitle=Not enough usable photos",
      LOC("$$$/Calotype/Train/NotEnough=^1 of the selected photos can be used (videos and other files are skipped).",
        #reg.uuids), "warning")
  end

  -- Accepted photos: the Bridge decides which carry the marker, from the ratings and labels
  -- registered with the photos (one rule for the menu and the window, ADR 013 update).

  local job, jobErr = BridgeClient.queueTrain {
    schema_version = "bridge-train-v1",
    profile_name = choice.name,
    genre = choice.genre,
    format_type = reg.formats.raw and "raw" or "jpeg_tiff",
    color_type = choice.colorType,
    lr_catalog_uuids = reg.uuids,
    base_preset = choice.basePreset,
    profile_id = choice.profileId,             -- retrain this profile; only sent when set
    untouched = choice.untouched,              -- a preset's placeholders; only sent when set
    accepted_marker = choice.marker,           -- kept on the profile; the Bridge applies it
  }
  if not job then return result(false, "Calotype", jobErr) end
  Log.info("train job %s queued with %d photos", job.job_id, #reg.uuids)

  local final, waitErr = JobWait.waitForJob(job.job_id, progress, LOC "$$$/Calotype/Train/Label=Training")
  if not final then
    if waitErr == "canceled" then
      return result(false, LOC "$$$/Calotype/Train/BackgroundTitle=Training continues in the background",
        LOC "$$$/Calotype/Train/Background=The Bridge keeps working on it. The profile appears in \"Apply profile\" once it is ready.",
        "info", { canceled = true, job_id = job.job_id })
    end
    return result(false, "Calotype", waitErr, nil, { job_id = job.job_id })
  end
  if final.status ~= "completed" then
    return result(false, LOC "$$$/Calotype/Train/FailedTitle=Training failed",
      final.last_error or LOC "$$$/Calotype/Common/NoReason=No reason given.", nil, { job_id = job.job_id })
  end
  return result(true, LOC("$$$/Calotype/Train/ReadyTitle=Profile \"^1\" is ready", choice.name),
    LOC "$$$/Calotype/Train/Ready=Select photos and use \"Apply profile to selected photos...\".", "info",
    { job_id = job.job_id, profile_id = final.profile_id, photos = #reg.uuids })
end

--- Apply `profile` to `photos`. options.straighten: also level photos with clear lines;
-- options.retouch: ids of Lightroom AI-mask retouches to add (see Retouch.lua);
-- options.learnFromEdits: photos of the selection already edited set the shoot's look and
-- stay as they are; options.consistentSeries: photos of one scene (close in time and alike)
-- get exposure and white balance that agree; options.look: develop settings of a preset whose look replaces the
-- profile's (LookPresets.settings) — the edited photos' shared look still goes on top. A profile from Actions.ownEditsProfile always learns from the edits.
-- options.fresh: start from zero — every selected photo is reset first (Fresh.lua), so the
-- result is exactly the profile's values and the look, nothing left from earlier edits. Then
-- no photo is an example: it needs a trained profile and switches learnFromEdits off.
function Actions.apply(catalog, photos, profile, progress, options)
  options = options or {}
  if profile.own_edits and options.fresh then
    return result(false, LOC "$$$/Calotype/Fresh/NeedsProfileTitle=Start from zero needs a profile",
      LOC "$$$/Calotype/Fresh/NeedsProfile=After a reset no photo is edited, so there is nothing to learn from in the selection. Choose a trained profile, or switch start from zero off.",
      "warning")
  end
  if options.fresh then options.learnFromEdits = false end
  if profile.own_edits then options.learnFromEdits = true end
  -- Only photos of the profile's file type: RAW white balance (Kelvin) and JPEG
  -- white balance (relative) are different sliders.
  local matching, wrongType = {}, 0
  for _, photo in ipairs(photos) do
    if PhotoData.formatType(photo:getRawMetadata("fileFormat")) == profile.format_type then
      matching[#matching + 1] = photo
    else
      wrongType = wrongType + 1
    end
  end
  if #matching == 0 then
    return result(false, LOC "$$$/Calotype/Apply/NoMatchTitle=No matching photos",
      LOC("$$$/Calotype/Apply/NoMatch=\"^1\" is a ^2 profile; none of the selected photos is ^2.",
        profile.name, formatText(profile.format_type)), "warning")
  end

  local reset, resetSnapshot = 0, nil
  if options.fresh then
    progress:setCaption(LOC "$$$/Calotype/Fresh/Resetting=Resetting the photos")
    reset, resetSnapshot = Fresh.start(catalog, matching)
    Log.info("start from zero: %d photos reset", reset)
  end

  local reg, regErr = JobWait.registerPhotos(matching, progress)
  if not reg then
    if regErr == "canceled" then return result(false, "Calotype", regErr, "info", { canceled = true }) end
    return result(false, "Calotype", regErr)
  end

  local job, jobErr = BridgeClient.queueEdit {
    schema_version = "bridge-edit-v1",
    profile_id = profile.profile_id,              -- nil for "your edits" only
    format_type = profile.own_edits and profile.format_type or nil,
    lr_catalog_uuids = reg.uuids,
    -- Options only sent when asked: older Bridges rejected fields they did not know.
    straighten = options.straighten or nil,
    learn_from_edits = options.learnFromEdits or nil,
    consistent_series = options.consistentSeries or nil,
    base_preset = options.look,                -- only sent when a look was chosen
    -- The engine plans a fresh start itself (no examples, no own crop); the reset above
    -- stays for engines that do not know the field.
    fresh = options.fresh or nil,
  }
  if not job then return result(false, "Calotype", jobErr) end
  Log.info("edit job %s queued with %d photos", job.job_id, #reg.uuids)

  local final, waitErr = JobWait.waitForJob(job.job_id, progress, LOC "$$$/Calotype/Apply/Label=Editing")
  if not final then
    if waitErr == "canceled" then
      return result(false, LOC "$$$/Calotype/Apply/StoppedTitle=Stopped waiting",
        LOC "$$$/Calotype/Apply/Stopped=The Bridge finishes the job, but the results are not applied. Run \"Apply profile\" again later.",
        "info", { canceled = true, job_id = job.job_id })
    end
    return result(false, "Calotype", waitErr, nil, { job_id = job.job_id })
  end
  if final.status ~= "completed" and Actions.failedFor(final, "no_examples", "no edited photos") then
    return result(false, LOC "$$$/Calotype/Apply/NoExamplesTitle=Nothing to learn from",
      LOC "$$$/Calotype/Apply/NoExamples=None of the selected photos is edited yet. Edit a few typical photos of the shoot, select them together with the rest and try again.",
      "warning", { job_id = job.job_id })
  end
  if final.status ~= "completed" then
    return result(false, LOC "$$$/Calotype/Apply/FailedTitle=Editing failed",
      final.last_error or LOC "$$$/Calotype/Common/NoReason=No reason given.", nil, { job_id = job.job_id })
  end

  progress:setCaption(LOC "$$$/Calotype/Apply/Writing=Writing develop settings")
  local retouchIds = options.retouch or {}
  -- Learned mask strengths (from the profile or the shoot's edited photos) add their masks too.
  local learnedKinds, anyRetouch = {}, #retouchIds > 0
  for _, r in ipairs(final.results or {}) do
    if type(r.retouch) == "table" then
      for id in pairs(r.retouch) do learnedKinds[id] = true; anyRetouch = true end
    end
  end
  local presets = anyRetouch and Retouch.findPresets() or {}
  local missingPresets = 0
  for _, id in ipairs(Retouch.idsFor(retouchIds, learnedKinds)) do
    if not presets[id] then missingPresets = missingPresets + 1 end
  end
  local applied, appliedUuids, straightened, keptCrop, masksAdded, edited = 0, {}, 0, 0, 0, {}
  local examples, noPreview = 0, 0
  local learnedFor = {}   -- photo → learned strengths, set once Lightroom detected the masks
  if anyRetouch then
    -- Own transaction: Lightroom applies settings at the end of a transaction, so removing our
    -- earlier masks in the same one as adding the new would drop the new masks again.
    catalog:withWriteAccessDo(LOC "$$$/Calotype/Retouch/Prepare=Calotype: prepare retouch", function()
      for _, r in ipairs(final.results or {}) do
        local photo = reg.photosByUuid[r.lr_catalog_uuid]
        if photo then Retouch.prepare(photo, Retouch.idsFor(retouchIds, r.retouch)) end
      end
    end, { timeout = 60 })
  end
  catalog:withWriteAccessDo(LOC("$$$/Calotype/Apply/Undo=Calotype: ^1", profile.name), function()
    for _, r in ipairs(final.results or {}) do
      local photo = reg.photosByUuid[r.lr_catalog_uuid]
      if photo and type(r.lr_settings) == "table" then
        local settings = r.lr_settings
        -- A photo already cropped or straightened keeps its own crop: the server leaves our
        -- crop keys out and says so (kept_crop).
        if r.kept_crop == true then
          keptCrop = keptCrop + 1
        elseif settings.CropAngle ~= nil then
          straightened = straightened + 1
        end
        photo:applyDevelopSettings(PhotoData.prepareSettings(settings))
        local ids = Retouch.idsFor(retouchIds, r.retouch)
        if #ids > 0 then masksAdded = masksAdded + Retouch.apply(photo, presets, ids) end
        if type(r.retouch) == "table" then learnedFor[#learnedFor + 1] = { photo, r.retouch } end
        edited[#edited + 1] = photo
        applied = applied + 1
        appliedUuids[#appliedUuids + 1] = r.lr_catalog_uuid
      elseif r.no_result == "example" then
        examples = examples + 1
      elseif r.no_result == "no_preview" then
        noPreview = noPreview + 1
      end
    end
  end, { timeout = 60 })
  Log.info("edit job %s: applied %d of %d", job.job_id, applied, #reg.uuids)

  local notes = {}
  local masks = { added = masksAdded, found = 0, removed = 0, pending = 0, learned = 0 }
  if missingPresets > 0 then
    notes[#notes + 1] = LOC "$$$/Calotype/Retouch/Missing=Retouch presets not found. Start the Bridge once, then restart Lightroom so it loads them."
  end
  if masksAdded > 0 then
    progress:setCaption(LOC "$$$/Calotype/Retouch/Detecting=Lightroom detects the masks")
    local found, removed, pending = Retouch.finish(catalog, edited, progress)
    if pending == nil then
      notes[#notes + 1] = LOC "$$$/Calotype/Retouch/Manual=To finish the masks: Photo > Develop Settings > Update AI Settings."
    else
      masks.found, masks.removed, masks.pending = found, removed, #pending
      notes[#notes + 1] = LOC("$$$/Calotype/Retouch/Done=Retouch: ^1 masks set, ^2 had nothing to find and were removed.",
        found, removed)
      if #pending > 0 then
        notes[#notes + 1] = LOC("$$$/Calotype/Retouch/Pending=^1 photos still need Photo > Develop Settings > Update AI Settings.",
          #pending)
      end
    end
    if #learnedFor > 0 then
      -- Separate transaction after the detection: only values of existing masks change.
      catalog:withWriteAccessDo(LOC "$$$/Calotype/Retouch/Strengths=Calotype: learned mask strengths", function()
        for _, pr in ipairs(learnedFor) do
          masks.learned = masks.learned + Retouch.setStrengths(pr[1], pr[2])
        end
      end, { timeout = 60 })
      notes[#notes + 1] = LOC("$$$/Calotype/Retouch/Learned=Mask strengths learned from your edits: ^1.",
        Retouch.titles(learnedKinds))
    end
    notes[#notes + 1] = LOC("$$$/Calotype/Retouch/Snapshot/Hint=The original is kept as the snapshot \"^1\".", Retouch.SNAPSHOT)
  end
  if examples + noPreview > 0 then
    -- The engine said why (newer engines): one note per reason.
    if examples > 0 then
      notes[#notes + 1] = LOC("$$$/Calotype/Apply/ExamplesOnly=^1 photos stayed as they are: your edited photos set the look.", examples)
    end
    if noPreview > 0 then
      notes[#notes + 1] = LOC("$$$/Calotype/Apply/NoResult=^1 photos got no result (no usable preview).", noPreview)
    end
  elseif applied < #reg.uuids and options.learnFromEdits then
    notes[#notes + 1] = LOC("$$$/Calotype/Apply/Examples=^1 photos stayed as they are: your edited photos set the look (or a photo had no usable preview).",
      #reg.uuids - applied)
  elseif applied < #reg.uuids then
    notes[#notes + 1] = LOC("$$$/Calotype/Apply/NoResult=^1 photos got no result (no usable preview).", #reg.uuids - applied)
  end
  if reset > 0 then
    notes[#notes + 1] = LOC("$$$/Calotype/Fresh/Done=^1 photos were reset first. The state before is kept as the snapshot \"^2\".",
      reset, resetSnapshot)
  end
  if straightened > 0 then
    notes[#notes + 1] = LOC("$$$/Calotype/Apply/Straightened=^1 photos were straightened.", straightened)
  end
  if keptCrop > 0 then
    notes[#notes + 1] = LOC("$$$/Calotype/Apply/KeptCrop=^1 photos kept their own crop.", keptCrop)
  end
  if wrongType > 0 then
    notes[#notes + 1] = LOC("$$$/Calotype/Apply/WrongType=^1 photos were skipped because they are not ^2.",
      wrongType, formatText(profile.format_type))
  end
  return result(true, LOC("$$$/Calotype/Apply/DoneTitle=\"^1\" applied to ^2 photos", profile.name, applied),
    #notes > 0 and table.concat(notes, "\n") or LOC "$$$/Calotype/Apply/UndoHint=Use Edit > Undo to revert.", "info",
    { job_id = job.job_id, applied = applied, applied_uuids = appliedUuids, skipped_type = wrongType,
      straightened = straightened, kept_crop = keptCrop, masks = masks, reset = reset })
end

-- ---------------------------------------------------------------------------- culling

local BUCKETS = {
  { key = "keep", title = LOC "$$$/Calotype/Cull/Keep=1 Keep" },
  { key = "uncertain", title = LOC "$$$/Calotype/Cull/Uncertain=2 Check" },
  { key = "reject", title = LOC "$$$/Calotype/Cull/Reject=3 Sort out" },
}
Actions.CULL_PARENT = "Calotype"


--- Sort `photos` into keep / check / sort out. Photos that already have stars or a pick/reject
-- flag teach the scorer. The result goes into collections in the set "Calotype > <name>";
-- stars, flags and labels stay untouched. options.set_name overrides the set name.
function Actions.cull(catalog, photos, progress, options)
  options = options or {}
  -- Series (near-identical shots) are found in shooting order. Read the times first: catalog
  -- calls yield, and yielding inside table.sort's comparator is an error in Lightroom.
  local meta = catalog:batchGetRawMetadata(photos, { "dateTimeOriginal", "dateTime" })
  local when, ordered = {}, {}
  for i, p in ipairs(photos) do
    local m = meta[p] or {}
    when[p] = m.dateTimeOriginal or m.dateTime or 0
    ordered[i] = p
  end
  table.sort(ordered, function(a, b) return when[a] < when[b] end)

  local reg, regErr = JobWait.registerPhotos(ordered, progress)
  if not reg then
    if regErr == "canceled" then return result(false, "Calotype", regErr, "info", { canceled = true }) end
    return result(false, "Calotype", regErr)
  end
  -- catalog_path: the Bridge reads Lightroom's assisted-culling scores from it (if any).
  local job, jobErr = BridgeClient.queueCull { schema_version = "bridge-cull-v1", lr_catalog_uuids = reg.uuids,
    catalog_path = catalog.getPath and catalog:getPath() or nil }
  if not job then return result(false, "Calotype", jobErr) end
  Log.info("cull job %s queued with %d photos", job.job_id, #reg.uuids)

  local final, waitErr = JobWait.waitForJob(job.job_id, progress, LOC "$$$/Calotype/Cull/Label=Sorting")
  if not final then
    if waitErr == "canceled" then
      return result(false, LOC "$$$/Calotype/Apply/StoppedTitle=Stopped waiting",
        LOC "$$$/Calotype/Cull/Stopped=The Bridge finishes the job, but no collections were made. Run it again later.",
        "info", { canceled = true, job_id = job.job_id })
    end
    return result(false, "Calotype", waitErr, nil, { job_id = job.job_id })
  end
  if final.status ~= "completed" then
    return result(false, LOC "$$$/Calotype/Cull/FailedTitle=Sorting failed",
      final.last_error or LOC "$$$/Calotype/Common/NoReason=No reason given.", nil, { job_id = job.job_id })
  end

  local byBucket, counts, method, decisions = { keep = {}, uncertain = {}, reject = {} }, {}, "rules", {}
  for _, r in ipairs(final.results or {}) do
    local photo = reg.photosByUuid[r.lr_catalog_uuid]
    if photo and byBucket[r.bucket] then
      local list = byBucket[r.bucket]
      list[#list + 1] = photo
      method = r.method or method
      decisions[#decisions + 1] = { uuid = r.lr_catalog_uuid, bucket = r.bucket, reason = r.reason }
    end
  end
  local setName = options.set_name or LOC("$$$/Calotype/Cull/SetName=Culling ^1", os.date("%Y-%m-%d %H:%M"))
  progress:setCaption(LOC "$$$/Calotype/Cull/Writing=Creating collections")
  catalog:withWriteAccessDo(LOC "$$$/Calotype/Cull/Undo=Calotype: culling", function()
    local parent = catalog:createCollectionSet(Actions.CULL_PARENT, nil, true)
    local set = catalog:createCollectionSet(setName, parent, true)
    for _, b in ipairs(BUCKETS) do
      local collection = catalog:createCollection(b.title, set, true)
      collection:removeAllPhotos()
      if #byBucket[b.key] > 0 then collection:addPhotos(byBucket[b.key]) end
      counts[b.key] = #byBucket[b.key]
    end
  end, { timeout = 60 })
  Log.info("cull job %s: keep %d, check %d, sort out %d (%s)", job.job_id, counts.keep, counts.uncertain,
    counts.reject, method)

  local how = method == "learned"
    and LOC "$$$/Calotype/Cull/Learned=Learned from the photos you had already rated or flagged."
    or LOC "$$$/Calotype/Cull/Rules=Starter rules — rate or flag about 10 keepers and 10 rejects among the selected photos, and Calotype learns your taste."
  return result(true, LOC("$$$/Calotype/Cull/DoneTitle=^1 photos sorted", counts.keep + counts.uncertain + counts.reject),
    LOC("$$$/Calotype/Cull/Done=Keep ^1, check ^2, sort out ^3.^nCollections: Calotype > ^4^n^5",
      counts.keep, counts.uncertain, counts.reject, setName, how), "info",
    { job_id = job.job_id, counts = counts, method = method, set_name = setName, decisions = decisions })
end

return Actions
