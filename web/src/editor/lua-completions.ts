// Deliberately limited to standard Lua: host APIs vary with the deployed runtime.
export const luaKeywords =
  'and break do else elseif end false for function goto if in local nil not or repeat return then true until while'.split(
    ' ',
  )
export const luaGlobals = [
  'assert',
  'error',
  'ipairs',
  'next',
  'pairs',
  'pcall',
  'print',
  'rawequal',
  'rawget',
  'rawlen',
  'rawset',
  'require',
  'select',
  'setmetatable',
  'getmetatable',
  'tonumber',
  'tostring',
  'type',
  'xpcall',
]
export const luaLibraries: Record<string, string[]> = {
  math: [
    'abs',
    'ceil',
    'floor',
    'max',
    'min',
    'sqrt',
    'sin',
    'cos',
    'tan',
    'log',
    'exp',
    'random',
    'randomseed',
    'huge',
    'pi',
  ],
  string: [
    'byte',
    'char',
    'find',
    'format',
    'gmatch',
    'gsub',
    'len',
    'lower',
    'match',
    'rep',
    'reverse',
    'sub',
    'upper',
  ],
  table: ['concat', 'insert', 'move', 'pack', 'remove', 'sort', 'unpack'],
  coroutine: [
    'create',
    'isyieldable',
    'resume',
    'running',
    'status',
    'wrap',
    'yield',
  ],
  utf8: ['char', 'codes', 'codepoint', 'len', 'offset'],
}
export const luaSnippets = [
  {
    label: 'function',
    detail: '局部函数',
    body: 'local function ${1:name}(${2:args})\n\t$0\nend',
  },
  {
    label: 'if',
    detail: '条件判断',
    body: 'if ${1:condition} then\n\t$0\nend',
  },
  {
    label: 'for',
    detail: '数值循环',
    body: 'for ${1:i} = ${2:1}, ${3:10} do\n\t$0\nend',
  },
  {
    label: 'pairs',
    detail: '遍历表',
    body: 'for ${1:key}, ${2:value} in pairs(${3:items}) do\n\t$0\nend',
  },
]
export function libraryBeforeCursor(line: string): string | undefined {
  return line.match(/\b([A-Za-z_]\w*)\.\w*$/)?.[1]
}
