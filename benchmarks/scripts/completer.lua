-- Shell completion plugin, same ranking as completer.mr: branches matching the typed
-- prefix (glob `f**`, i.e. a plain prefix) plus the pinned default branch; default branch
-- weight 1000, others 100 - #name; highest weight first, ties by name; at most 12 rows.
local MAX_ROWS = 12

local function by_weight_then_name(a, b)
  if a.weight ~= b.weight then
    return a.weight > b.weight
  end
  return a.name < b.name
end

function complete(current, default_branch)
  local pattern = "^" .. current
  local rows, n = {}, 0
  for _, branch in ipairs(git_branches()) do
    if branch == default_branch then
      n = n + 1
      rows[n] = { name = branch, weight = 1000 }
    elseif string.match(branch, pattern) then
      n = n + 1
      rows[n] = { name = branch, weight = 100 - #branch }
    end
  end
  table.sort(rows, by_weight_then_name)
  local top = {}
  for i = 1, math.min(n, MAX_ROWS) do
    top[i] = rows[i].name
  end
  return top
end
