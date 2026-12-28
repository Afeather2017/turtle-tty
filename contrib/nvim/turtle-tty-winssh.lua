-- Windows 10's SSH console can print the body of Neovim's XTGETTCAP
-- clipboard query (+q4D73) over the first line of the file.
if not vim.env.SSH_CONNECTION or vim.fn.has('win32') == 0 or vim.fn.has('nvim-0.11') == 0 then
  return
end

local build = tonumber(vim.uv.os_uname().release:match('^10%.0%.(%d+)'))
if build and build < 22000 then
  local features = vim.g.termfeatures or {}
  if features.osc52 == nil then
    features.osc52 = false
    vim.g.termfeatures = features
  end
end
