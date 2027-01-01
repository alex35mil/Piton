-- Closing an agent's tab, or deleting the agent. piton deletes the checkout
-- (`piton worker delete`), stopping its Pi sessions first.

local util = require("piton.util")
local config = require("piton.config")
local log = require("piton.notify")
local cli = require("piton.cli")
local tabs = require("piton.tabs")

local M = {}

---@param agent Agent
function M.close_tab(agent)
    require("snacks").picker({
        title = "Close: " .. agent.label,
        items = {
            { text = "Delete agent", action = "delete" },
            { text = "Close tab", action = "close-tab" },
        },
        format = function(item)
            return { { " ", "SnacksPickerIcon" }, { item.text } }
        end,
        confirm = function(picker, item)
            picker:close()
            if not item then
                return
            end
            if item.action == "close-tab" then
                vim.cmd("tabclose")
            elseif item.action == "delete" then
                M.delete(agent)
            end
        end,
        layout = { preset = "select" },
    })
end

--- The names of `buffers`, for a question.
---@param buffers AgentBuffer[]
---@return string
local function names(buffers)
    local all = vim.tbl_map(function(buffer)
        return buffer.name
    end, buffers)
    return table.concat(util.head(all, 15), "\n")
end

--- Closes the deleted agent's tab and its buffers: their files are gone. An edit the user didn't agree to discard, made while
--- the deletion ran, has its only copy in its buffer, so they're asked; on no, those buffers and the tab stay.
---@param agent Agent
---@param discarded table<integer, integer> The `changedtick` each unsaved buffer had when the user agreed to discard it.
local function close_deleted(agent, discarded)
    local edited = vim.tbl_filter(function(buffer)
        return buffer.modified and discarded[buffer.buf] ~= buffer.tick
    end, M.agent_buffers(agent.path))
    local keep = {}
    if #edited > 0 then
        local message = "Agent "
            .. agent.label
            .. " is deleted. Edited meanwhile, and never saved:\n"
            .. names(edited)
        if not config.confirm(message .. "\n\nDiscard these edits?") then
            for _, buffer in ipairs(edited) do
                keep[buffer.buf] = true
            end
        end
        -- The question let the user edit again, where it doesn't block.
        for _, buffer in ipairs(M.agent_buffers(agent.path)) do
            local asked = vim.iter(edited):any(function(other)
                return other.buf == buffer.buf and other.tick == buffer.tick
            end)
            if buffer.modified and not asked and discarded[buffer.buf] ~= buffer.tick then
                keep[buffer.buf] = true
            end
        end
    end
    local tab = tabs.find(agent.path)
    if tab and vim.tbl_isempty(keep) then
        vim.cmd("tabclose " .. vim.api.nvim_tabpage_get_number(tab))
    end
    for _, buffer in ipairs(M.agent_buffers(agent.path)) do
        if not keep[buffer.buf] then
            pcall(vim.api.nvim_buf_delete, buffer.buf, { force = true })
        end
    end
    log.info("Deleted agent: " .. agent.path)
    if not vim.tbl_isempty(keep) then
        log.info("Its unsaved buffers stay open: save them somewhere else")
    end
end

--- Deletes the agent after every question is answered; its tab stays open until then.
---@param agent Agent
function M.delete(agent)
    util.async(function()
        local unsaved = vim.tbl_filter(function(buffer)
            return buffer.modified
        end, M.agent_buffers(agent.path))
        local discarded = {}
        if #unsaved > 0 then
            for _, buffer in ipairs(unsaved) do
                discarded[buffer.buf] = buffer.tick
            end
            local message = "Unsaved changes in agent " .. agent.label .. ":\n" .. names(unsaved)
            if not config.confirm(message .. "\n\nDiscard and delete?") then
                log.info("Kept agent: " .. agent.path)
                return
            end
        end

        -- The daemon checks a parent's children, then leftovers with flagged sessions, before it changes anything: each
        -- answer retries, for what its question showed.
        local force, with_children = false, false
        local result = cli.delete(agent.path, force, with_children)
        if result.kind == "refused" and result.refusal.kind == "has_children" then
            local message = "Agent "
                .. agent.label
                .. " is a parent's. Its children's agents are deleted with it, their work included:\n"
                .. table.concat(result.refusal.children, "\n")
            if not config.confirm(message .. "\n\nDelete them all?") then
                log.info("Kept agent: " .. agent.path)
                return
            end
            with_children = true
            result = cli.delete(agent.path, force, with_children, result.refusal.seen)
        end
        if result.kind == "refused" and result.refusal.kind == "leftovers" then
            local message = "Agent " .. agent.label .. cli.leftovers(result.refusal)
            if not config.confirm(message .. "\n\nDelete anyway?") then
                log.info("Kept agent: " .. agent.path)
                return
            end
            force = true
            result = cli.delete(agent.path, force, with_children, result.refusal.seen)
        end

        if result.kind == "refused" then
            util.refuse("Can't delete agent " .. agent.label .. ": " .. cli.describe(result.refusal))
        elseif result.kind == "deleted" then
            close_deleted(agent, discarded)
        end
    end)
end

---@class AgentBuffer
---@field buf integer
---@field name string Path relative to the agent.
---@field modified boolean
---@field tick integer Its `changedtick`: another one after every edit.

--- Buffers whose file is inside the agent.
---@param path string
---@return AgentBuffer[]
function M.agent_buffers(path)
    local prefix = path .. "/"
    local buffers = {}
    for _, buf in ipairs(vim.api.nvim_list_bufs()) do
        local name = vim.api.nvim_buf_get_name(buf)
        if vim.startswith(name, prefix) then
            table.insert(buffers, {
                buf = buf,
                name = name:sub(#prefix + 1),
                modified = vim.bo[buf].modified,
                tick = vim.api.nvim_buf_get_changedtick(buf),
            })
        end
    end
    return buffers
end

return M
