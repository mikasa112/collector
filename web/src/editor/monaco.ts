import * as monaco from 'monaco-editor/editor/editor.api'
import 'monaco-editor/languages/definitions/lua/register'
import 'monaco-editor/editor/contrib/suggest/browser/suggestController'
import 'monaco-editor/editor/contrib/snippet/browser/snippetController2'
import 'monaco-editor/editor/contrib/find/browser/findController'
import 'monaco-editor/editor/contrib/bracketMatching/browser/bracketMatching'
import EditorWorker from 'monaco-editor/editor/editor.worker?worker'
import {
  libraryBeforeCursor,
  luaGlobals,
  luaKeywords,
  luaLibraries,
  luaSnippets,
} from './lua-completions'

self.MonacoEnvironment = { getWorker: () => new EditorWorker() }
monaco.editor.defineTheme('collector', {
  base: 'vs-dark',
  inherit: true,
  rules: [],
  colors: {
    'editor.background': '#0b111b',
    'editorLineNumber.foreground': '#71849d',
    'editorCursor.foreground': '#38d5c5',
    'editor.selectionBackground': '#38d5c530',
  },
})
monaco.languages.registerCompletionItemProvider('lua', {
  triggerCharacters: ['.'],
  provideCompletionItems(model, position) {
    const word = model.getWordUntilPosition(position)
    const range = new monaco.Range(
      position.lineNumber,
      word.startColumn,
      position.lineNumber,
      word.endColumn,
    )
    const line = model
      .getLineContent(position.lineNumber)
      .slice(0, position.column - 1)
    const library = libraryBeforeCursor(line)
    const kind = monaco.languages.CompletionItemKind
    if (library)
      return {
        suggestions: (luaLibraries[library] ?? []).map((label) => ({
          label,
          insertText: label,
          kind: kind.Function,
          detail: `Lua ${library}`,
          range,
        })),
      }
    return {
      suggestions: [
        ...luaKeywords.map((label) => ({
          label,
          insertText: label,
          kind: kind.Keyword,
          range,
        })),
        ...luaGlobals.map((label) => ({
          label,
          insertText: label,
          kind: kind.Function,
          detail: 'Lua 标准函数',
          range,
        })),
        ...Object.keys(luaLibraries).map((label) => ({
          label,
          insertText: label,
          kind: kind.Module,
          range,
        })),
        ...luaSnippets.map((snippet) => ({
          label: snippet.label,
          insertText: snippet.body,
          detail: snippet.detail,
          kind: kind.Snippet,
          insertTextRules:
            monaco.languages.CompletionItemInsertTextRule.InsertAsSnippet,
          range,
        })),
      ],
    }
  },
})
export { monaco }
