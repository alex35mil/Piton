-- `piton worker`: piton lists agent checkouts with their live sessions, says
-- which checkout is one, and deletes them. Its `--json` responses are validated
-- here, at the boundary.

---@class PitonWorker
---@field path string
---@field source string
---@field label string
---@field item_id string?

---@alias PitonSessionStatus "idle" | "working" | "needs_input" | "stopping"

---@class PitonSession
---@field key integer
---@field status PitonSessionStatus

---@class PitonWorkerEntry
---@field worker PitonWorker
---@field sessions PitonSession[]

---@alias PitonWorkerRefusal
---| { kind: "not_a_repository", path: string }
---| { kind: "invalid_name", name: string }
---| { kind: "exists", path: string }
---| { kind: "being_deleted", path: string }
---| { kind: "not_cleared", path: string, message: string }
---| { kind: "bad_workers_dir", path: string, what: "not_a_folder" | "symlink" | "checkout" }
---| { kind: "unknown_default", checkout: string }
---| { kind: "not_a_worker", path: string }
---| { kind: "leftovers", path: string, lines: string[], flagged?: string[], seen: string }
---| { kind: "has_children", path: string, children: string[], seen: string }
---| { kind: "changed", path: string }
---| { kind: "invalid_configuration", message: string }
---| { kind: "fetch", checkout: string, message: string }
---| { kind: "protected_files_update", into: PitonUpdateTarget, upstream: string, target: string, files: string[] }
---| { kind: "update_denied", into: PitonUpdateTarget, files: string[] }
---| { kind: "integration_unavailable", integration: string, program: string, message: string }
---| { kind: "failed", message: string }

--- The checkout a protected-files update changes.
---@alias PitonUpdateTarget
---| { kind: "new_worker", source: string, worker: string } A new agent, which gets the remote's files.
---| { kind: "source", checkout: string } The source, brought up to date after shipping.

---@alias PitonDeleteResult
---| { kind: "deleted", stopped: integer }
---| { kind: "refused", refusal: PitonWorkerRefusal }

---@alias PitonInfoResult
---| { kind: "worker", worker: PitonWorker }
---| { kind: "not_a_worker" }

local util = require("piton.util")

local M = {}

local REFUSAL_KINDS = {
    not_a_repository = true,
    invalid_name = true,
    exists = true,
    being_deleted = true,
    not_cleared = true,
    bad_workers_dir = true,
    unknown_default = true,
    not_a_worker = true,
    leftovers = true,
    has_children = true,
    changed = true,
    invalid_configuration = true,
    fetch = true,
    protected_files_update = true,
    update_denied = true,
    integration_unavailable = true,
    failed = true,
}

local SESSION_STATUSES = { idle = true, working = true, needs_input = true, stopping = true }

-- Exit codes of `piton worker --json`.
local EXIT_OK = 0
local EXIT_REFUSED = 4

--- Run `piton worker <args> --json` and return its decoded response. Refuses
--- when piton fails or the daemon isn't running; never falls back to doing the
--- work here.
---@param args string[]
---@return table response
local function run(args)
    local cmd = vim.list_extend({ "piton", "worker" }, args)
    table.insert(cmd, "--json")
    local result = util.exec(cmd)
    local ok, response = pcall(vim.json.decode, result.stdout or "", { luanil = { object = true, array = true } })
    response = ok and type(response) == "table" and response or nil

    if result.code == EXIT_OK or result.code == EXIT_REFUSED then
        if not response then
            util.refuse("Unexpected output from `piton worker " .. args[1] .. "`: " .. vim.trim(result.stdout or ""))
        end
        return response --[[@as table]]
    end

    if response and response.type == "error" then
        util.refuse("piton worker " .. args[1] .. " failed: " .. tostring(response.message))
    end
    local stderr = vim.trim(result.stderr or "")
    if stderr:find("daemon not reachable", 1, true) then
        util.refuse("The piton daemon isn't running, so agents can't be managed:\n" .. stderr)
    end
    util.refuse("piton worker " .. args[1] .. " failed (exit " .. result.code .. "):\n" .. stderr)
    error("unreachable")
end

---@param value any
---@return PitonWorker
local function worker(value)
    if type(value) ~= "table" or type(value.path) ~= "string" or type(value.source) ~= "string" then
        util.refuse("Unexpected worker from piton: " .. vim.inspect(value))
    end
    return {
        path = value.path,
        source = value.source,
        label = type(value.label) == "string" and value.label or vim.fs.basename(value.path),
        item_id = type(value.item_id) == "string" and value.item_id or nil,
    }
end

---@param value any
---@return PitonWorkerRefusal
local function refusal(value)
    if type(value) ~= "table" or not REFUSAL_KINDS[value.kind] then
        util.refuse("piton refused for a reason this editor doesn't know: " .. vim.inspect(value))
    end
    if value.kind == "protected_files_update" or value.kind == "update_denied" then
        local into = value.into
        local known = type(into) == "table"
            and (
                (into.kind == "new_worker" and type(into.source) == "string" and type(into.worker) == "string")
                or (into.kind == "source" and type(into.checkout) == "string")
            )
        if not known then
            util.refuse("piton named a checkout this editor doesn't know: " .. vim.inspect(value))
        end
    end
    return value --[[@as PitonWorkerRefusal]]
end

---@param value any
---@return PitonSession[]
local function sessions(value)
    local result = {}
    for _, session in ipairs(type(value) == "table" and value or {}) do
        if type(session) == "table" and SESSION_STATUSES[session.status] then
            table.insert(result, { key = session.key, status = session.status })
        end
    end
    return result
end

---@param response table
---@param command string
local function unexpected(response, command)
    util.refuse("Unexpected response to `piton worker " .. command .. "`: " .. vim.inspect(response))
end

--- The worker containing `path` (the worker itself or a folder inside it),
--- as piton decides it from the checkout's Git config and folder layout. Read
--- by the CLI itself, so it works without the daemon. Refuses only when piton
--- fails.
---@param path string
---@return PitonInfoResult
function M.info(path)
    local response = run({ "info", path })
    if response.type == "worker" then
        return { kind = "worker", worker = worker(response.worker) }
    elseif response.type == "worker_refused" then
        local r = refusal(response.refusal)
        if r.kind == "not_a_worker" then
            return { kind = "not_a_worker" }
        end
        util.refuse("Can't tell whether " .. path .. " is an agent: " .. M.describe(r))
    end
    unexpected(response, "info")
    error("unreachable")
end

--- The workers of `from`'s source, with their live sessions. Refuses when
--- piton can't list them.
---@param from string The source checkout or any of its workers.
---@return PitonWorkerEntry[]
function M.list(from)
    local response = run({ "ls", "--source", from })
    if response.type == "workers" then
        local entries = {}
        for _, entry in ipairs(response.workers or {}) do
            table.insert(entries, { worker = worker(entry), sessions = sessions(entry.sessions) })
        end
        return entries
    elseif response.type == "worker_refused" then
        util.refuse("Can't list agents: " .. M.describe(refusal(response.refusal)))
    end
    unexpected(response, "ls")
    error("unreachable")
end

--- What a `leftovers` refusal would take, after the agent's name: its unpushed
--- work, then the sessions the user flagged there.
---@param refusal { lines: string[], flagged?: string[] }
---@return string
function M.leftovers(refusal)
    local parts = {}
    if #refusal.lines > 0 then
        table.insert(parts, " isn't clean:\n" .. table.concat(refusal.lines, "\n"))
    end
    if refusal.flagged and #refusal.flagged > 0 then
        table.insert(parts, " has flagged sessions:\n" .. table.concat(refusal.flagged, "\n"))
    end
    return table.concat(parts, "\n\nIt")
end

--- Stop the worker's sessions and delete it. Every refusal comes before
--- anything changes: `has_children` (a parent's worker, whose children's
--- workers go with it) unless `with_children`, and `leftovers` (uncommitted
--- changes, unpushed commits, or flagged sessions) unless `force`. Each carries
--- what it's about: pass it back as `seen` with the user's yes, and the daemon
--- refuses (`changed`) when that isn't what's there any more.
---@param path string
---@param force boolean
---@param with_children? boolean
---@param seen? string
---@return PitonDeleteResult
function M.delete(path, force, with_children, seen)
    local args = { "delete", path }
    if force then
        table.insert(args, "--force")
    end
    if with_children then
        table.insert(args, "--with-children")
    end
    if seen then
        vim.list_extend(args, { "--seen", seen })
    end
    local response = run(args)
    if response.type == "worker_deleted" then
        return {
            kind = "deleted",
            stopped = type(response.stopped) == "number" and response.stopped or 0,
        }
    elseif response.type == "worker_refused" then
        return { kind = "refused", refusal = refusal(response.refusal) }
    end
    unexpected(response, "delete")
    error("unreachable")
end

---@param refusal_value PitonWorkerRefusal
---@return string
function M.describe(refusal_value)
    local r = refusal_value
    if r.kind == "not_a_repository" then
        return r.path .. " is not a git checkout"
    elseif r.kind == "invalid_name" then
        return "Invalid agent name: " .. r.name
    elseif r.kind == "exists" then
        return "Already exists: " .. r.path
    elseif r.kind == "being_deleted" then
        return r.path .. " is still being deleted; try again when its files are gone"
    elseif r.kind == "not_cleared" then
        return ("%s was deleted, but not all of its files (%s); `piton worker delete %s` removes what's left"):format(
            r.path,
            r.message,
            r.path
        )
    elseif r.kind == "bad_workers_dir" then
        local what = ({
            not_a_folder = "isn't a folder",
            symlink = "is a symbolic link",
            checkout = "is a Git checkout of its own",
        })[r.what] or ("is unusable (" .. tostring(r.what) .. ")")
        return r.path .. " can't hold agents: it " .. what .. "; move it aside"
    elseif r.kind == "unknown_default" then
        return "can't tell the default branch of " .. r.checkout .. " (run `git remote set-head origin --auto`)"
    elseif r.kind == "not_a_worker" then
        return r.path .. " is not an agent"
    elseif r.kind == "leftovers" then
        return r.path .. M.leftovers(r)
    elseif r.kind == "changed" then
        return r.path .. " changed since you were asked; nothing was deleted. Delete it again to see what's there now"
    elseif r.kind == "has_children" then
        return r.path .. " is a parent's agent; its children's agents go with it:\n" .. table.concat(r.children, "\n")
    elseif
        r.kind == "invalid_configuration"
        or r.kind == "fetch"
        or r.kind == "integration_unavailable"
        or r.kind == "failed"
    then
        return r.message
    elseif r.kind == "protected_files_update" then
        local files = table.concat(util.head(r.files, 15), "\n")
        if r.into.kind == "new_worker" then
            return ("The new agent %s gets %s, whose protected files differ from %s:\n%s"):format(
                r.into.worker,
                r.upstream,
                r.into.source,
                files
            )
        end
        return ("Updating %s to %s changes protected files, which the sandbox can't write:\n%s"):format(
            r.into.checkout,
            r.upstream,
            files
        )
    elseif r.kind == "update_denied" then
        local into = r.into.kind == "new_worker" and ("the new agent " .. r.into.worker) or r.into.checkout
        return ("Updating %s changes protected files, and `update_protected_files = \"deny\"` in [workers.permissions] refuses it:\n%s"):format(
            into,
            table.concat(util.head(r.files, 15), "\n")
        )
    end
    error("unknown piton refusal: " .. vim.inspect(r))
end

return M
