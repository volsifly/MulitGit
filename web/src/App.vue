<script setup lang="ts">
import { computed, defineAsyncComponent, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
const RepoTerminal = defineAsyncComponent(() => import('./RepoTerminal.vue'))
import { initializeBackend, backendURL, backendHeaders, chooseDirectory, isDesktop } from './backend'
import { isMarkdownPath, renderCode, renderMarkdown } from './rendering'
import RepositoryTreeItem from './RepositoryTreeItem.vue'
import { buildRepositoryTrees } from './repositoryTree'

type ChangedFile = { path: string; originalPath?: string; code: string; staged: boolean; status: string }
type Repository = {
  path: string; name: string; branch: string; dirty: boolean; files: ChangedFile[]
  upstream?: string; ahead: number; behind: number; lastFetch?: string; fetchError?: string; createdAt?: number; lastModified: number
}
type RepoSort = 'name' | 'created' | 'modified'
type RootConfig = { watchRoots: string[] }
type FileContent = { path: string; preview: string; binary: boolean; truncated: boolean; deleted: boolean; diff: string }
type AIMessage = { role: 'user' | 'assistant'; content: string }
type CompareRow = { leftLine?: number; rightLine?: number; leftText: string; rightText: string; leftKind: 'context' | 'removed' | 'empty'; rightKind: 'context' | 'added' | 'empty' }
type AppSettings = { baseUrl: string; model: string; apiKey: string; fontSize: number; fontFamily: 'system' | 'mono'; wordWrap: boolean; commitTemplate: string; commitGuidelines: string }

const defaultSettings: AppSettings = {
  baseUrl: '', model: '', apiKey: '', fontSize: 13, fontFamily: 'system', wordWrap: true,
  commitTemplate: '<type>(<scope>): <subject>\n\n<body>\n\n<footer>',
  commitGuidelines: '- 使用中文，概括所选变更的共同目的；多个无关目的应拆分提交，不要把文件名简单拼成标题。\n- type 选择最贴切的一项：feat（新增能力）、fix（修复问题）、docs（文档）、style（纯格式）、refactor（重构）、perf（性能）、test（测试）、build（构建）、ci（持续集成）、chore（维护）、revert（回退）。\n- scope 使用所属模块或功能的简短名称；无法判断时省略。\n- subject 准确描述改动目的，避免“更新文件”“优化代码”等空泛措辞，通常不超过 50 个汉字。\n- body 说明必要背景、实现要点和影响；只写 diff 能证实的内容，不重复标题、不臆测。\n- 仅在确有不兼容变更时说明 BREAKING CHANGE；仅当 diff 提供编号时添加 issue 或工单引用。',
}

const page = ref<'workspace' | 'settings'>('workspace')
const roots = ref<string[]>([])
const repos = ref<Repository[]>([])
const selectedRepoPath = ref('')
const selectedFilePath = ref('')
const selectedFiles = ref<string[]>([])
const activeTab = ref<'diff' | 'preview' | 'summary' | 'history' | 'terminal'>('diff')
const terminalRepos = ref<string[]>([])
type HistoryCommit = { hash: string; shortHash: string; author: string; date: string; subject: string; body: string }
const historyCommits = ref<HistoryCommit[]>([])
const historyScope = ref<'repo' | 'file'>('repo')
const historyLoading = ref(false)
const historyHasMore = ref(false)
const historyError = ref('')
const historySelected = ref<HistoryCommit | null>(null)
const historyDiff = ref('')
const historyDiffLoading = ref(false)
const historyTruncated = ref(false)
let historyRequest = 0
let historyDetailRequest = 0
const diffMode = ref<'side-by-side' | 'unified'>('side-by-side')
const fileContent = ref<FileContent | null>(null)
const imagePreviewFailed = ref(false)
const commitMessage = ref('')
const pushAfterCommit = ref(loadPushAfterCommit())
function loadPushAfterCommit(): boolean {
  try { return localStorage.getItem('mulitgit.pushAfterCommit') === 'true' }
  catch { return false }
}
watch(pushAfterCommit, value => {
  try { localStorage.setItem('mulitgit.pushAfterCommit', String(value)) }
  catch { /* Keep the current preference usable when browser storage is unavailable. */ }
}, { flush: 'sync' })
const busy = ref('')
const error = ref('')
const notice = ref('')
const filter = ref('')
const collapsedTreePaths = ref<Set<string>>(loadCollapsedTreePaths())
function loadCollapsedTreePaths(): Set<string> {
  try {
    const saved: unknown = JSON.parse(localStorage.getItem('mulitgit.collapsedTreePaths') ?? '[]')
    return new Set(Array.isArray(saved) ? saved.filter((key): key is string => typeof key === 'string') : [])
  } catch { return new Set() }
}
function toggleTreeFolder(key: string) {
  const next = new Set(collapsedTreePaths.value)
  if (next.has(key)) next.delete(key)
  else next.add(key)
  collapsedTreePaths.value = next
  localStorage.setItem('mulitgit.collapsedTreePaths', JSON.stringify([...next]))
}
function selectTreeRepo(path: string) {
  const repo = repos.value.find(item => item.path === path)
  if (repo) void selectRepo(repo)
}
const savedRepoSort = localStorage.getItem('mulitgit.repoSort')
const repoSort = ref<RepoSort>(savedRepoSort === 'name' || savedRepoSort === 'created' || savedRepoSort === 'modified' ? savedRepoSort : 'modified')
const settings = ref<AppSettings>({ ...defaultSettings })
const showApiKey = ref(false)
const settingsBusy = ref('')
const aiBusy = ref(false)
const aiMessages = ref<AIMessage[]>([])
const aiPrompt = ref('')
const aiScope = ref<'file' | 'all'>('file')
const aiMessagesElement = ref<HTMLElement | null>(null)
const aiContextVersion = ref(0)
let refreshTimer: number | undefined
let repositoryVersion = 0
let refreshRequest = 0

const selectedRepo = computed(() => repos.value.find(repo => repo.path === selectedRepoPath.value) ?? null)
const visibleFiles = computed(() => (selectedRepo.value?.files ?? []).filter(file => file.path.toLowerCase().includes(filter.value.toLowerCase())))
const splitDiffRows = computed(() => parseUnifiedDiff(fileContent.value?.diff ?? ''))
const isImagePreview = computed(() => isImagePath(selectedFilePath.value))
const imagePreviewUrl = computed(() => selectedRepoPath.value && selectedFilePath.value
  ? backendURL(`/api/asset?repo=${encodeURIComponent(selectedRepoPath.value)}&path=${encodeURIComponent(selectedFilePath.value)}`)
  : '')
const repositoryTrees = computed(() => buildRepositoryTrees(roots.value, repos.value, repoSort.value))
const selectedCount = computed(() => selectedFiles.value.length)
const isMarkdownPreview = computed(() => isMarkdownPath(selectedFilePath.value))
const renderedMarkdown = computed(() => fileContent.value ? renderMarkdown(fileContent.value.preview, selectedRepoPath.value, selectedFilePath.value) : '')
const highlightedPreview = computed(() => fileContent.value ? renderCode(fileContent.value.preview, selectedFilePath.value) : '')
type ResizablePane = 'sidebar' | 'changes'
const layoutKey = 'mulitgit.workspaceLayout'
const minimumWidth = { sidebar: 210, changes: 260 }
const maximumWidth = 650

function loadWorkspaceLayout() {
  try {
    const saved = JSON.parse(localStorage.getItem(layoutKey) ?? '{}')
    const width = (pane: ResizablePane) => Number.isFinite(saved?.[pane])
      ? Math.max(minimumWidth[pane], Math.min(maximumWidth, saved[pane]))
      : null
    return { sidebar: width('sidebar'), changes: width('changes'), collapsed: saved?.collapsed === true }
  } catch {
    return { sidebar: null, changes: null, collapsed: false }
  }
}

const workspaceLayout = ref(loadWorkspaceLayout())
const sidebarPane = ref<HTMLElement | null>(null)
const changesPane = ref<HTMLElement | null>(null)
const draggingPane = ref<ResizablePane | null>(null)
let paneDrag: { pointerId: number; startX: number; startWidth: number } | undefined

function saveWorkspaceLayout() {
  try { localStorage.setItem(layoutKey, JSON.stringify(workspaceLayout.value)) }
  catch { /* Layout remains usable when browser storage is unavailable. */ }
}

function toggleSidebar() {
  workspaceLayout.value.collapsed = !workspaceLayout.value.collapsed
  saveWorkspaceLayout()
}

function paneWidth(pane: ResizablePane) {
  return (pane === 'sidebar' ? sidebarPane.value : changesPane.value)?.getBoundingClientRect().width
    ?? minimumWidth[pane]
}

function setPaneWidth(pane: ResizablePane, width: number) {
  workspaceLayout.value[pane] = Math.round(Math.max(minimumWidth[pane], Math.min(maximumWidth, width)))
}

function startPaneResize(event: PointerEvent, pane: ResizablePane) {
  if (event.button !== 0 || paneDrag) return
  const handle = event.currentTarget as HTMLElement
  handle.setPointerCapture(event.pointerId)
  paneDrag = { pointerId: event.pointerId, startX: event.clientX, startWidth: paneWidth(pane) }
  draggingPane.value = pane
  event.preventDefault()
}

function movePaneResize(event: PointerEvent) {
  if (paneDrag?.pointerId !== event.pointerId || !draggingPane.value) return
  setPaneWidth(draggingPane.value, paneDrag.startWidth + event.clientX - paneDrag.startX)
}

function finishPaneResize(event: PointerEvent) {
  if (paneDrag?.pointerId !== event.pointerId) return
  paneDrag = undefined
  draggingPane.value = null
  saveWorkspaceLayout()
}

function resizePaneWithKey(event: KeyboardEvent, pane: ResizablePane) {
  if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return
  event.preventDefault()
  setPaneWidth(pane, paneWidth(pane) + (event.key === 'ArrowLeft' ? -16 : 16))
  saveWorkspaceLayout()
}

const appStyle = computed(() => ({
  '--saved-sidebar-width': workspaceLayout.value.sidebar === null ? undefined : `${workspaceLayout.value.sidebar}px`,
  '--saved-changes-width': workspaceLayout.value.changes === null ? undefined : `${workspaceLayout.value.changes}px`,
  '--ui-font-scale': String(settings.value.fontSize / 11),
  '--ui-font-size': `${settings.value.fontSize}px`,
  '--code-font-size': `${settings.value.fontSize}px`,
  '--code-font-family': settings.value.fontFamily === 'mono' ? "'SFMono-Regular', Consolas, monospace" : "'SFMono-Regular', Consolas, 'Liberation Mono', monospace",
  '--code-white-space': settings.value.wordWrap ? 'pre-wrap' : 'pre',
}))

function changeRepoSort() {
  localStorage.setItem('mulitgit.repoSort', repoSort.value)
}
function isImagePath(path: string) {
  return /\.(png|jpe?g|gif|webp|avif|bmp|svg)$/i.test(path)
}
function parseUnifiedDiff(diff: string): CompareRow[] {
  const rows: CompareRow[] = []
  let oldLine = 0
  let newLine = 0
  let inHunk = false
  let removed: Array<{ line: number; text: string }> = []
  let added: Array<{ line: number; text: string }> = []

  const flushChanges = () => {
    const count = Math.max(removed.length, added.length)
    for (let index = 0; index < count; index++) {
      const left = removed[index]
      const right = added[index]
      rows.push({
        leftLine: left?.line,
        rightLine: right?.line,
        leftText: left?.text ?? '',
        rightText: right?.text ?? '',
        leftKind: left ? 'removed' : 'empty',
        rightKind: right ? 'added' : 'empty',
      })
    }
    removed = []
    added = []
  }

  for (const line of diff.split('\n')) {
    if (line.startsWith('@@ ')) {
      flushChanges()
      inHunk = true
      const header = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(line)
      if (header) {
        oldLine = Number(header[1])
        newLine = Number(header[2])
      }
      continue
    }
    if (!inHunk) continue
    if (line.startsWith(' ')) {
      flushChanges()
      rows.push({ leftLine: oldLine++, rightLine: newLine++, leftText: line.slice(1), rightText: line.slice(1), leftKind: 'context', rightKind: 'context' })
    } else if (line.startsWith('-')) {
      removed.push({ line: oldLine++, text: line.slice(1) })
    } else if (line.startsWith('+')) {
      added.push({ line: newLine++, text: line.slice(1) })
    } else if (!line.startsWith('\\')) {
      flushChanges()
      inHunk = false
    }
  }
  flushChanges()
  return rows
}
function iconFor(code: string) {
  if (code === '??') return '＋'
  if (code.includes('D')) return '−'
  if (code.includes('A')) return '＋'
  if (code.includes('R')) return '↗'
  return 'M'
}
function statusClass(code: string) {
  if (code === '??' || code.includes('A')) return 'added'
  if (code.includes('D')) return 'deleted'
  return 'modified'
}
function formatDate(value?: string) {
  if (!value) return '尚未检查'
  const date = new Date(value)
  return Number.isNaN(date.getTime()) ? value : date.toLocaleString()
}
async function api<T>(url: string, init?: RequestInit): Promise<T> {
  const response = await fetch(backendURL(url), { ...init, headers: { 'Content-Type': 'application/json', ...backendHeaders(), ...init?.headers } })
  const payload = await response.json().catch(() => ({}))
  if (!response.ok) throw new Error(payload.error || `请求失败 (${response.status})`)
  return payload as T
}
async function loadRoots() {
  const config = await api<RootConfig>('/api/roots')
  roots.value = config.watchRoots ?? []
}
async function loadSettings() {
  settings.value = { ...defaultSettings, ...await api<AppSettings>('/api/settings') }
}
async function refreshRepos(keepSelection = true) {
  const version = repositoryVersion
  const request = ++refreshRequest
  try {
    const data = await api<{ roots: string[]; repos: Repository[] }>('/api/repos')
    if (version !== repositoryVersion || request !== refreshRequest) return
    repos.value = data.repos ?? []
    roots.value = data.roots ?? roots.value
    if (keepSelection && selectedRepoPath.value && !repos.value.some(repo => repo.path === selectedRepoPath.value)) {
      selectedRepoPath.value = ''
      selectedFilePath.value = ''
      fileContent.value = null
    }
    if (selectedRepoPath.value) {
      const current = repos.value.find(repo => repo.path === selectedRepoPath.value)
      if (current && selectedFilePath.value && !current.files.some(file => file.path === selectedFilePath.value)) {
        selectedFilePath.value = ''
        fileContent.value = null
      }
    }
  } catch (cause) { error.value = (cause as Error).message }
}
watch([activeTab, selectedRepoPath], () => {
  if (activeTab.value === 'terminal' && selectedRepoPath.value && !terminalRepos.value.includes(selectedRepoPath.value)) {
    terminalRepos.value.push(selectedRepoPath.value)
  }
})
async function loadHistory(append = false) {
  const repo = selectedRepoPath.value
  if (!repo) return
  const request = ++historyRequest
  historyLoading.value = true
  historyError.value = ''
  if (!append) {
    historyCommits.value = []
    historySelected.value = null
    historyDiff.value = ''
    historyHasMore.value = false
    historyDetailRequest++
    historyDiffLoading.value = false
  }
  try {
    const query = new URLSearchParams({ repo, offset: String(append ? historyCommits.value.length : 0) })
    if (historyScope.value === 'file' && selectedFilePath.value) query.set('file', selectedFilePath.value)
    const data = await api<{ commits: HistoryCommit[]; hasMore: boolean }>(`/api/history?${query}`)
    if (request !== historyRequest) return
    historyCommits.value = append ? [...historyCommits.value, ...data.commits] : data.commits
    historyHasMore.value = data.hasMore
  } catch (cause) {
    if (request === historyRequest) historyError.value = (cause as Error).message
  } finally { if (request === historyRequest) historyLoading.value = false }
}
async function selectHistoryCommit(commit: HistoryCommit) {
  const request = ++historyDetailRequest
  historySelected.value = commit
  historyDiff.value = ''
  historyTruncated.value = false
  historyDiffLoading.value = true
  historyError.value = ''
  try {
    const query = new URLSearchParams({ repo: selectedRepoPath.value, hash: commit.hash })
    const data = await api<{ diff: string; truncated: boolean }>(`/api/history/commit?${query}`)
    if (request !== historyDetailRequest) return
    historyDiff.value = data.diff
    historyTruncated.value = data.truncated
  } catch (cause) {
    if (request === historyDetailRequest) historyError.value = (cause as Error).message
  } finally { if (request === historyDetailRequest) historyDiffLoading.value = false }
}
watch([activeTab, selectedRepoPath, selectedFilePath, historyScope], () => {
  if (!selectedFilePath.value && historyScope.value === 'file') { historyScope.value = 'repo'; return }
  if (activeTab.value === 'history') void loadHistory()
  else { historyRequest++; historyDetailRequest++; historyLoading.value = false; historyDiffLoading.value = false }
})
async function addRoot() {
  if (busy.value) return
  error.value = ''
  try {
    const path = await chooseDirectory()
    if (!path?.trim()) return
    busy.value = 'root'
    const config = await api<RootConfig>('/api/roots', { method: 'POST', body: JSON.stringify({ path: path.trim() }) })
    roots.value = config.watchRoots ?? []
    await refreshRepos(false)
  } catch (cause) { error.value = (cause as Error).message }
  finally { busy.value = '' }
}
async function removeRoot(index: number) {
  if (!window.confirm(`移除监控目录？\n${roots.value[index]}`)) return
  try {
    const config = await api<RootConfig>(`/api/roots?index=${index}`, { method: 'DELETE' })
    roots.value = config.watchRoots ?? []
    await refreshRepos(false)
  } catch (cause) { error.value = (cause as Error).message }
}
async function selectRepo(repo: Repository) {
  selectedRepoPath.value = repo.path
  selectedFilePath.value = ''
  aiContextVersion.value++
  aiScope.value = 'file'
  aiMessages.value = []
  aiPrompt.value = ''
  selectedFiles.value = repo.files.map(file => file.path)
  fileContent.value = null
  activeTab.value = 'diff'
  error.value = ''
  notice.value = ''
  try {
    const fresh = await api<Repository>(`/api/repo?path=${encodeURIComponent(repo.path)}`)
    updateRepo(fresh)
    selectedFiles.value = fresh.files.map(file => file.path)
    if (fresh.files.length) await selectFile(fresh.files[0].path)
    void fetchRemote(repo.path, true)
  } catch (cause) { error.value = (cause as Error).message }
}
function updateRepo(updated: Repository) {
  repositoryVersion++
  if (activeTab.value === 'history' && selectedRepoPath.value === updated.path) void loadHistory()
  const index = repos.value.findIndex(repo => repo.path === updated.path)
  if (index >= 0) repos.value.splice(index, 1, { ...repos.value[index], ...updated, createdAt: updated.createdAt ?? repos.value[index].createdAt })
  if (selectedRepoPath.value === updated.path) {
    selectedFiles.value = selectedFiles.value.filter(path => updated.files.some(file => file.path === path))
    if (selectedFilePath.value && !updated.files.some(file => file.path === selectedFilePath.value)) {
      selectedFilePath.value = ''
      fileContent.value = null
      aiContextVersion.value++
      aiMessages.value = []
    }
  }
}
async function selectFile(path: string) {
  selectedFilePath.value = path
  aiContextVersion.value++
  aiScope.value = 'file'
  aiMessages.value = []
  aiPrompt.value = ''
  activeTab.value = 'diff'
  fileContent.value = null
  imagePreviewFailed.value = false
  if (!selectedRepoPath.value) return
  try {
    fileContent.value = await api<FileContent>(`/api/file?repo=${encodeURIComponent(selectedRepoPath.value)}&path=${encodeURIComponent(path)}`)
  } catch (cause) { error.value = (cause as Error).message }
}
function toggleFile(path: string) {
  selectedFiles.value = selectedFiles.value.includes(path)
    ? selectedFiles.value.filter(item => item !== path)
    : [...selectedFiles.value, path]
}
function toggleAll() {
  selectedFiles.value = selectedFiles.value.length === visibleFiles.value.length ? [] : visibleFiles.value.map(file => file.path)
}
async function fetchRemote(path = selectedRepoPath.value, quiet = false) {
  if (!path) return
  if (!quiet) { busy.value = 'fetch'; error.value = '' }
  try {
    const updated = await api<Repository>('/api/fetch', { method: 'POST', body: JSON.stringify({ path }) })
    updateRepo(updated)
    if (!quiet && updated.behind > 0) notice.value = `远端有 ${updated.behind} 个新提交，可选择快进拉取。`
    if (quiet && updated.behind > 0) notice.value = `该仓库远端领先 ${updated.behind} 个提交。`
  } catch (cause) {
    if (!quiet) error.value = (cause as Error).message
    else if (selectedRepoPath.value === path) notice.value = `远端检查失败：${(cause as Error).message}`
  } finally { if (!quiet) busy.value = '' }
}
async function pullRepo() {
  const repo = selectedRepo.value
  if (!repo || !window.confirm(`将对 ${repo.name} 执行 fast-forward 拉取。继续？`)) return
  busy.value = 'pull'; error.value = ''
  try {
    const updated = await api<Repository>('/api/pull', { method: 'POST', body: JSON.stringify({ path: repo.path }) })
    updateRepo(updated)
    notice.value = '拉取完成。'
    selectedFiles.value = updated.files.map(file => file.path)
  } catch (cause) { error.value = (cause as Error).message }
  finally { busy.value = '' }
}
async function pushRepository(repo: Repository): Promise<string> {
  if (repo.upstream && repo.behind > 0) {
    throw new Error('远端已有新提交，请先拉取或处理分叉后再推送。')
  }
  const destination = repo.upstream || `origin/${repo.branch}`
  const result = await api<{ repo: Repository; published: boolean }>('/api/push', {
    method: 'POST', body: JSON.stringify({ path: repo.path }),
  })
  updateRepo(result.repo)
  return result.published
    ? `分支已发布到 ${result.repo.upstream || destination}，并设置了 upstream。`
    : `已推送到 ${result.repo.upstream || destination}。`
}
async function pushRepo() {
  const repo = selectedRepo.value
  if (!repo || busy.value) return
  busy.value = 'push'; error.value = ''; notice.value = ''
  try {
    notice.value = await pushRepository(repo)
  } catch (cause) { error.value = (cause as Error).message }
  finally { busy.value = '' }
}
async function commitSelected() {
  if (busy.value) return
  const repo = selectedRepo.value
  if (!repo || !selectedFiles.value.length || !commitMessage.value.trim()) {
    error.value = '先选择文件并填写 commit 信息。'; return
  }
  const paths = selectedFiles.value.slice()
  const shouldPush = pushAfterCommit.value
  let committedHash = ''
  busy.value = 'commit'; error.value = ''; notice.value = ''
  try {
    const result = await api<{ hash: string; repo: Repository }>('/api/commit', {
      method: 'POST', body: JSON.stringify({ path: repo.path, files: paths, message: commitMessage.value.trim() }),
    })
    committedHash = result.hash
    updateRepo(result.repo)
    if (selectedRepoPath.value === repo.path) {
      commitMessage.value = ''
      selectedFiles.value = result.repo.files.map(file => file.path)
    }
    notice.value = `提交完成 · ${result.hash}`
    if (shouldPush) {
      busy.value = 'push'
      const pushNotice = await pushRepository(result.repo)
      notice.value = `提交完成 · ${result.hash}；${pushNotice}`
    }
  } catch (cause) {
    error.value = committedHash
      ? `提交已完成 · ${committedHash}，推送失败：${(cause as Error).message}`
      : (cause as Error).message
  }
  finally { busy.value = '' }
}
async function discardFile(file: ChangedFile) {
  const repo = selectedRepo.value
  if (!repo) return
  const consequence = file.code === '??' || file.code.includes('A')
    ? '该文件将被删除。'
    : file.status === '重命名'
      ? `文件将恢复为原路径 ${file.originalPath ?? ''}，重命名会被撤销。`
      : '该文件的暂存区和工作区修改都会恢复到最近一次提交。'
  if (!window.confirm(`撤销 ${file.path} 的修改？\n\n${consequence}\n此操作无法通过 MulitGit 撤回。`)) return
  busy.value = `discard:${file.path}`
  error.value = ''
  try {
    const updated = await api<Repository>('/api/discard', {
      method: 'POST', body: JSON.stringify({ path: repo.path, file: file.path }),
    })
    updateRepo(updated)
    selectedFiles.value = selectedFiles.value.filter(path => updated.files.some(item => item.path === path))
    if (selectedFilePath.value === file.path) {
      selectedFilePath.value = ''
      fileContent.value = null
      aiMessages.value = []
    }
    notice.value = `已撤销 ${file.path} 的修改。`
  } catch (cause) { error.value = (cause as Error).message }
  finally { busy.value = '' }
}
async function saveSettings() {
  settingsBusy.value = 'save'
  error.value = ''
  try {
    settings.value = await api<AppSettings>('/api/settings', { method: 'PUT', body: JSON.stringify(settings.value) })
    notice.value = '设置和 API Key 已保存到本机配置。'
  } catch (cause) { error.value = (cause as Error).message }
  finally { settingsBusy.value = '' }
}
async function testModel() {
  settingsBusy.value = 'test'
  error.value = ''
  try {
    settings.value = await api<AppSettings>('/api/settings', { method: 'PUT', body: JSON.stringify(settings.value) })
    const result = await api<{ message: string }>('/api/ai/test', { method: 'POST', body: JSON.stringify({ apiKey: settings.value.apiKey }) })
    notice.value = `模型连接成功：${result.message}`
  } catch (cause) { error.value = (cause as Error).message }
  finally { settingsBusy.value = '' }
}
async function setAIScope(scope: 'file' | 'all') {
  if (aiScope.value === scope) return
  aiScope.value = scope
  aiContextVersion.value++
  aiMessages.value = []
  aiPrompt.value = ''
  await nextTick()
  aiMessagesElement.value?.scrollTo({ top: 0 })
}
async function startAISummary(scope: 'file' | 'all') {
  await setAIScope(scope)
  aiContextVersion.value++
  aiMessages.value = []
  await sendAIMessage(scope === 'file' ? '请总结当前文件的修改内容、改动原因和可能影响。' : '请总结本仓库所有修改文件的整体内容，归纳主要改动和可能影响。')
}
function clearAIConversation() {
  aiContextVersion.value++
  aiMessages.value = []
  aiPrompt.value = ''
}
async function sendAIMessage(text = aiPrompt.value) {
  if (!selectedRepo.value || !selectedFilePath.value || aiBusy.value || (!settings.value.baseUrl || !settings.value.model)) return
  const content = text.trim()
  if (!content) return
  const previous = aiMessages.value.slice()
  const contextVersion = aiContextVersion.value
  const conversation = [...previous, { role: 'user' as const, content }]
  aiMessages.value = conversation
  aiPrompt.value = ''
  aiBusy.value = true
  error.value = ''
  await nextTick()
  if (aiMessagesElement.value) aiMessagesElement.value.scrollTop = aiMessagesElement.value.scrollHeight
  try {
    const result = await api<{ content: string }>('/api/ai/generate', {
      method: 'POST',
      body: JSON.stringify({ repo: selectedRepo.value.path, task: 'chat', scope: aiScope.value, path: selectedFilePath.value, messages: conversation.slice(-20), apiKey: settings.value.apiKey }),
    })
    if (contextVersion === aiContextVersion.value) {
      aiMessages.value.push({ role: 'assistant', content: result.content })
      await nextTick()
      if (aiMessagesElement.value) aiMessagesElement.value.scrollTop = aiMessagesElement.value.scrollHeight
    }
  } catch (cause) {
    if (contextVersion === aiContextVersion.value) {
      aiMessages.value = previous
      aiPrompt.value = content
      error.value = (cause as Error).message
    }
  } finally { aiBusy.value = false }
}
async function generateCommitDraft() {
  error.value = ''
  if (!selectedFiles.value.length) { error.value = '先选择要提交的文件。'; return }
  if (selectedRepo.value && settings.value.baseUrl && settings.value.model) {
    aiBusy.value = true
    try {
      const result = await api<{ content: string }>('/api/ai/generate', {
        method: 'POST',
        body: JSON.stringify({ repo: selectedRepo.value.path, task: 'commit', files: selectedFiles.value, apiKey: settings.value.apiKey }),
      })
      commitMessage.value = result.content
      notice.value = 'AI 已根据所选文件的 diff 起草 commit message，可继续编辑。'
    } catch (cause) { error.value = (cause as Error).message }
    finally { aiBusy.value = false }
    return
  }
  const paths = selectedFiles.value
  const kinds = new Set((selectedRepo.value?.files ?? []).filter(file => paths.includes(file.path)).map(file => file.status))
  const verb = kinds.has('新增') ? '新增' : kinds.has('删除') ? '删除' : '更新'
  const first = paths[0].split('/').slice(-1)[0]
  commitMessage.value = `${verb} ${first}${paths.length > 1 ? ` 等 ${paths.length} 个文件` : ''}`
  notice.value = '尚未配置模型，已按文件名生成本地草稿。'
}

onMounted(async () => {
  try { await initializeBackend(); await Promise.all([loadRoots(), loadSettings()]); await refreshRepos(false) }
  catch (cause) { error.value = (cause as Error).message }
  refreshTimer = window.setInterval(() => void refreshRepos(), 2000)
})
onUnmounted(() => { if (refreshTimer) window.clearInterval(refreshTimer) })
</script>

<template>
  <main class="app-shell" :style="appStyle">
    <header class="topbar">
      <div class="brand"><div class="brand-mark"><img src="/mulitgit.svg" alt="" /></div><div><strong>MulitGit</strong><span>LOCAL WORKSPACE</span></div></div>
      <div class="topbar-right"><button v-if="page === 'workspace'" type="button" class="icon-button"
        aria-controls="workspace-sidebar" :aria-expanded="!workspaceLayout.collapsed"
        :aria-label="workspaceLayout.collapsed ? '展开监控列表' : '收起监控列表'"
        :title="workspaceLayout.collapsed ? '展开监控列表' : '收起监控列表'" @click="toggleSidebar">◫</button><span class="local-pill"><i></i> {{ isDesktop() ? '桌面客户端' : '本地运行' }}</span><button v-if="page === 'workspace'" class="icon-button" title="打开设置" @click="page = 'settings'">⚙</button><button v-else class="outline-button" @click="page = 'workspace'">← 返回工作台</button><button v-if="page === 'workspace'" class="icon-button" title="刷新仓库" @click="refreshRepos(false)">↻</button></div>
    </header>

    <section v-if="page === 'settings'" class="settings-page">
      <aside class="settings-nav panel">
        <span class="eyebrow">PREFERENCES</span><h2>设置</h2>
        <a class="settings-nav-item active" href="#model">模型配置</a><a class="settings-nav-item" href="#commit-template">提交信息模板</a><a class="settings-nav-item" href="#appearance">外观与编辑器</a>
      </aside>
      <div class="settings-content">
        <div class="settings-title"><span class="eyebrow">PREFERENCES</span><h1>设置</h1><p>模型连接信息和本地阅读偏好。</p></div>
        <section id="model" class="settings-card panel">
          <div class="settings-card-heading"><div><h2>模型配置</h2><p>兼容 OpenAI Chat Completions API 的服务。</p></div><span class="settings-icon">✦</span></div>
          <label class="settings-field"><span>API Base URL</span><input v-model="settings.baseUrl" placeholder="https://api.openai.com/v1" spellcheck="false" autocomplete="url" /></label>
          <label class="settings-field"><span>模型名称</span><input v-model="settings.model" placeholder="例如 gpt-4o-mini" spellcheck="false" /></label>
          <label class="settings-field"><span>API Key <small>可选，取决于服务配置</small></span><div class="secret-input"><input v-model="settings.apiKey" :type="showApiKey ? 'text' : 'password'" placeholder="输入 API Key" autocomplete="off"/><button class="secret-toggle" type="button" @click="showApiKey = !showApiKey">{{ showApiKey ? '隐藏' : '显示' }}</button></div></label>
          <div class="settings-hint">API Key 会保存在本机私有配置中并在重新进入设置时回填。AI 总结和追问只会发送当前文件或全部变更文件的 diff，最大 512 KB。</div>
          <div class="settings-actions"><button class="outline-button" :disabled="settingsBusy !== ''" @click="testModel">{{ settingsBusy === 'test' ? '连接中…' : '测试连接' }}</button><button class="primary-button" :disabled="settingsBusy !== ''" @click="saveSettings">{{ settingsBusy === 'save' ? '保存中…' : '保存模型设置' }}</button></div>
        </section>
        <section id="commit-template" class="settings-card panel">
          <div class="settings-card-heading"><div><h2>提交信息模板与规范</h2><p>分别设置提交格式和 AI 必须遵循的内容规范。</p></div><span class="settings-icon">⌘</span></div>
          <label class="settings-field"><span>Commit message 模板</span><textarea v-model="settings.commitTemplate" class="template-editor" rows="5" spellcheck="false" placeholder="例如：&#10;&lt;type&gt;(&lt;scope&gt;): &lt;subject&gt;&#10;&#10;&lt;body&gt;&#10;&#10;&lt;footer&gt;"></textarea></label>
          <div class="settings-hint">默认遵循 Conventional Commits。可用占位符：&lt;type&gt;、&lt;scope&gt;、&lt;subject&gt;、&lt;body&gt;、&lt;footer&gt;。空的正文或页脚会自动省略。</div>
          <label class="settings-field"><span>提交规范说明 <small>AI 会按这些规则判断类型、组织内容并避免空泛描述</small></span><textarea v-model="settings.commitGuidelines" class="template-editor guidelines-editor" rows="8" spellcheck="false" placeholder="说明提交信息的语言、type 选择、scope、标题、正文和页脚规则"></textarea></label>
          <div class="settings-actions"><button class="primary-button" :disabled="settingsBusy !== ''" @click="saveSettings">{{ settingsBusy === 'save' ? '保存中…' : '保存模板与规范' }}</button></div>
        </section>
        <section id="appearance" class="settings-card panel">
          <div class="settings-card-heading"><div><h2>外观与编辑器</h2><p>调整 Diff、代码和 Markdown 阅读体验。</p></div><span class="settings-icon">Aa</span></div>
          <label class="settings-field"><span>界面与代码字号 <b>{{ settings.fontSize }} px</b></span><input class="range-input" v-model.number="settings.fontSize" type="range" min="10" max="24" step="1" /></label>
          <div class="settings-hint">常规界面文字按此字号显示；辅助标签略小、标题按层级放大。代码与 Diff 使用设定的准确字号。</div>
          <label class="settings-field"><span>代码字体</span><select v-model="settings.fontFamily"><option value="system">系统等宽字体</option><option value="mono">等宽字体</option></select></label>
          <label class="settings-toggle"><span><b>代码自动换行</b><small>关闭后可横向滚动长行</small></span><input v-model="settings.wordWrap" type="checkbox" /></label>
          <div class="settings-preview"><span class="eyebrow">预览</span><pre :style="{ fontSize: `${settings.fontSize}px`, whiteSpace: settings.wordWrap ? 'pre-wrap' : 'pre' }">const change = 'readable';</pre></div>
          <div class="settings-actions"><button class="primary-button" :disabled="settingsBusy !== ''" @click="saveSettings">{{ settingsBusy === 'save' ? '保存中…' : '保存外观设置' }}</button></div>
        </section>
      </div>
    </section>

    <section v-show="page === 'workspace'" class="workspace" :class="{ 'sidebar-collapsed': workspaceLayout.collapsed, 'resizing-panes': draggingPane }">
      <aside v-show="!workspaceLayout.collapsed" id="workspace-sidebar" ref="sidebarPane" class="sidebar panel">
        <div class="section-heading"><div><span class="eyebrow">WORKSPACES</span><h2>监控目录</h2></div><div class="sidebar-tools"><select v-model="repoSort" class="sort-select" aria-label="仓库排序方式" title="仓库排序方式" @change="changeRepoSort"><option value="name">名称</option><option value="created">创建时间</option><option value="modified">修改时间</option></select><button class="square-button header-action-button" title="添加监控目录" aria-label="添加监控目录" @click="addRoot"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 5v14M5 12h14" /></svg></button></div></div>
        <div class="root-list">
          <div role="tree" aria-label="监控目录与仓库">
            <RepositoryTreeItem v-for="root in repositoryTrees" :key="root.key" :node="root"
              :collapsed="collapsedTreePaths" :selected-path="selectedRepoPath"
              @toggle="toggleTreeFolder" @select="selectTreeRepo" @remove="removeRoot" />
          </div>
          <div v-if="!roots.length" class="empty-state sidebar-empty"><div class="empty-icon">⌁</div><strong>添加一个工作目录</strong><span>自动查找目录下的 Git 仓库</span><button class="text-button" @click="addRoot">＋ 添加目录</button></div>
        </div>
        <div class="sidebar-footer"><span class="footer-dot"></span>{{ repos.length }} 个仓库 · 每 15 秒刷新</div>
      </aside>

      <div v-if="!workspaceLayout.collapsed" class="pane-resize-handle" role="separator" aria-orientation="vertical"
        aria-label="调整监控列表宽度" tabindex="0" @pointerdown="startPaneResize($event, 'sidebar')"
        @pointermove="movePaneResize" @pointerup="finishPaneResize" @pointercancel="finishPaneResize"
        @lostpointercapture="finishPaneResize" @keydown="resizePaneWithKey($event, 'sidebar')"></div>

      <section ref="changesPane" class="changes panel">
        <template v-if="selectedRepo">
          <div class="section-heading changes-heading"><div><span class="eyebrow">{{ selectedRepo.branch }}</span><h2>变更文件 <span class="count-badge">{{ selectedRepo.files.length }}</span></h2></div><button class="icon-button small header-action-button" title="刷新" aria-label="刷新变更文件" @click="refreshRepos()"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M20 11a8 8 0 0 0-14.7-4L4 9"/><path d="M4 5v4h4"/><path d="M4 13a8 8 0 0 0 14.7 4L20 15"/><path d="M20 19v-4h-4"/></svg></button></div>
          <div class="repo-path" :title="selectedRepo.path">{{ selectedRepo.path }}</div>
          <div class="filter-wrap"><span>⌕</span><input v-model="filter" placeholder="筛选文件" /><kbd>⌘ K</kbd></div>
          <div class="file-actions"><label class="check-all"><input type="checkbox" :checked="visibleFiles.length > 0 && selectedFiles.length === visibleFiles.length" @change="toggleAll" /> 全选</label><span>{{ selectedCount }} 已选</span></div>
          <div class="file-list">
            <div v-for="file in visibleFiles" :key="file.path" class="file-row" :class="{ chosen: selectedFilePath === file.path }" role="group" :aria-label="file.path" @click="selectFile(file.path)">
              <input type="checkbox" :checked="selectedFiles.includes(file.path)" @click.stop @change="toggleFile(file.path)" />
              <span class="file-status" :class="statusClass(file.code)">{{ iconFor(file.code) }}</span><span class="file-path" :title="file.path">{{ file.path.split('/').slice(-1)[0] }}<small v-if="file.path.includes('/')">{{ file.path.split('/').slice(0,-1).join('/') }}</small></span><span v-if="file.staged" class="staged-dot" title="已暂存"></span><button class="file-discard" type="button" :title="file.status === '冲突' ? '请先处理 Git 冲突' : '撤销此文件修改'" :aria-label="file.status === '冲突' ? '请先处理 Git 冲突' : '撤销此文件修改'" :disabled="busy !== '' || file.status === '冲突'" @click.stop="discardFile(file)"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M9 14 4 9l5-5"/><path d="M4 9h9a7 7 0 1 1-6.2 10.2"/></svg></button>
            </div>
            <div v-if="!visibleFiles.length" class="empty-state file-empty"><div class="empty-icon">✓</div><strong>工作区干净</strong><span>当前仓库没有待提交修改</span></div>
          </div>
          <div class="commit-box">
            <div class="commit-label"><span>COMMIT MESSAGE</span><button class="draft-button" :disabled="!selectedCount || aiBusy" @click="generateCommitDraft">{{ aiBusy ? '起草中…' : '✦ AI 起草' }}</button></div>
            <textarea v-model="commitMessage" placeholder="描述这次修改…" rows="5"></textarea>
            <div class="commit-actions">
              <button class="primary-button commit-button" :disabled="busy !== '' || !selectedCount || !commitMessage.trim()" @click="commitSelected"><span>{{ busy === 'commit' ? '提交中…' : busy === 'push' ? '推送中…' : `提交 ${selectedCount} 个文件` }}</span><span>↗</span></button>
              <label class="commit-push-option"><input v-model="pushAfterCommit" type="checkbox" :disabled="busy !== ''" />同时推送</label>
            </div>
          </div>
        </template>
        <div v-else class="empty-state select-repo"><div class="empty-icon">⌘</div><strong>选择一个仓库</strong><span>查看本地修改和远端状态</span></div>
      </section>

      <div class="pane-resize-handle" role="separator" aria-orientation="vertical"
        aria-label="调整文件列表宽度" tabindex="0" @pointerdown="startPaneResize($event, 'changes')"
        @pointermove="movePaneResize" @pointerup="finishPaneResize" @pointercancel="finishPaneResize"
        @lostpointercapture="finishPaneResize" @keydown="resizePaneWithKey($event, 'changes')"></div>

      <section class="inspector panel">
        <template v-if="selectedRepo">
          <div class="inspector-header"><div><span class="eyebrow">{{ selectedFilePath ? 'FILE INSPECTOR' : 'REPOSITORY' }}</span><h2>{{ selectedFilePath || selectedRepo.name }}</h2></div><div class="inspector-tools"><button class="outline-button" :disabled="busy !== ''" @click="fetchRemote()">{{ busy === 'fetch' ? '检查中…' : '↻ 检查远端' }}</button><button v-if="selectedRepo.behind > 0" class="primary-button pull-button" :disabled="busy !== '' || selectedRepo.dirty" :title="selectedRepo.dirty ? '先处理本地修改' : ''" @click="pullRepo">↓ 拉取 {{ selectedRepo.behind }}</button><button v-if="selectedRepo.ahead > 0 || !selectedRepo.upstream" class="outline-button push-button" :disabled="busy !== '' || (Boolean(selectedRepo.upstream) && selectedRepo.behind > 0)" :title="selectedRepo.behind > 0 ? '远端已有新提交，请先同步' : ''" @click="pushRepo">{{ busy === 'push' ? '推送中…' : selectedRepo.upstream ? `↑ 推送 ${selectedRepo.ahead}` : '↑ 发布分支' }}</button></div></div>
          <div class="remote-strip"><span class="branch-chip"><span>⑂</span>{{ selectedRepo.branch }}</span><span v-if="selectedRepo.upstream" class="remote-text">跟踪 {{ selectedRepo.upstream }} <span v-if="selectedRepo.ahead">· ↑{{ selectedRepo.ahead }}</span><span v-if="selectedRepo.behind">· ↓{{ selectedRepo.behind }}</span><span v-if="!selectedRepo.ahead && !selectedRepo.behind">· 已同步</span></span><span v-else class="remote-text">尚未设置 upstream</span><span class="remote-time">{{ formatDate(selectedRepo.lastFetch) }}</span></div>
          <div class="tabs"><button :disabled="!selectedFilePath" :class="{ active: activeTab === 'diff' }" @click="activeTab = 'diff'">Diff</button><button :disabled="!selectedFilePath" :class="{ active: activeTab === 'preview' }" @click="activeTab = 'preview'">文件预览</button><button :disabled="!selectedFilePath" :class="{ active: activeTab === 'summary' }" @click="activeTab = 'summary'">✦ AI 总结</button><button :class="{ active: activeTab === 'history' }" @click="activeTab = 'history'">历史</button><button :class="{ active: activeTab === 'terminal' }" @click="activeTab = 'terminal'">命令行</button></div>
          <RepoTerminal v-for="path in terminalRepos" :key="path" v-show="activeTab === 'terminal' && selectedRepoPath === path" :repo="path" :active="activeTab === 'terminal' && selectedRepoPath === path && page === 'workspace'" :font-size="settings.fontSize" :font-family="settings.fontFamily === 'mono' ? 'monospace' : 'Consolas, Liberation Mono, monospace'" @repo="updateRepo" />
          <div v-if="activeTab === 'history'" class="history-panel">
            <div class="history-toolbar"><strong>提交历史</strong><div class="diff-mode-switch"><button :class="{ active: historyScope === 'repo' }" @click="historyScope = 'repo'">当前分支</button><button :disabled="!selectedFilePath" :class="{ active: historyScope === 'file' }" @click="historyScope = 'file'">当前文件</button></div><button class="outline-button" :disabled="historyLoading" @click="loadHistory()">刷新</button></div>
            <div v-if="historyError" class="inline-empty history-error">{{ historyError }}</div>
            <div class="history-content">
              <div class="history-list">
                <button v-for="commit in historyCommits" :key="commit.hash" class="history-item" :class="{ active: historySelected?.hash === commit.hash }" @click="selectHistoryCommit(commit)"><strong>{{ commit.subject }}</strong><small><code>{{ commit.shortHash }}</code> · {{ commit.author }} · {{ new Date(commit.date).toLocaleString() }}</small></button>
                <div v-if="historyLoading" class="inline-empty">正在读取历史…</div><div v-else-if="!historyCommits.length" class="inline-empty">{{ historyScope === 'file' ? '该文件没有提交记录。' : '当前分支还没有提交记录。' }}</div>
                <button v-if="historyHasMore" class="outline-button history-more" :disabled="historyLoading" @click="loadHistory(true)">加载更多</button>
              </div>
              <div v-if="historySelected" class="history-detail"><div class="history-commit-message"><strong>{{ historySelected.subject }}</strong><small>{{ historySelected.hash }}<br />{{ historySelected.author }} · {{ new Date(historySelected.date).toLocaleString() }}</small><pre v-if="historySelected.body">{{ historySelected.body }}</pre></div><div v-if="historyDiffLoading" class="inline-empty">正在读取提交差异…</div><pre v-else class="history-diff"><span v-html="renderCode(historyDiff || '此提交没有可展示的差异。', 'commit.diff')"></span></pre><div v-if="historyTruncated" class="truncate-note">提交差异较大，仅展示前 512 KB。</div></div>
              <div v-else-if="historyCommits.length" class="inline-empty">选择一条提交，查看完整提交信息和变更差异。</div>
            </div>
          </div>
          <template v-else-if="activeTab !== 'terminal' && selectedFilePath && fileContent">
            <div v-if="activeTab === 'diff'" class="code-view diff-panel">
              <div class="diff-toolbar"><span>比较 <b>HEAD</b> 与 <b>工作区</b></span><div class="diff-mode-switch"><button :class="{ active: diffMode === 'side-by-side' }" @click="diffMode = 'side-by-side'">并排</button><button :class="{ active: diffMode === 'unified' }" @click="diffMode = 'unified'">统一</button></div></div>
              <div v-if="diffMode === 'side-by-side' && splitDiffRows.length" class="split-diff">
                <div class="split-diff-head"><span>HEAD 基线</span><span>当前工作区</span></div>
                <div v-for="(row, index) in splitDiffRows" :key="index" class="split-diff-row">
                  <div class="split-diff-cell" :class="row.leftKind"><span class="diff-line-number">{{ row.leftLine ?? '' }}</span><code>{{ row.leftText }}</code></div>
                  <div class="split-diff-cell" :class="row.rightKind"><span class="diff-line-number">{{ row.rightLine ?? '' }}</span><code>{{ row.rightText }}</code></div>
                </div>
              </div>
              <div v-else-if="diffMode === 'side-by-side'" class="inline-empty">{{ fileContent.binary || fileContent.diff.includes('Binary files') ? '二进制文件无法逐行比较，可在“文件预览”中查看图片。' : fileContent.diff || '没有可展示的差异。' }}</div>
              <div v-else class="diff-view"><pre>{{ fileContent.diff || '没有可展示的差异。' }}</pre></div>
            </div>
            <div v-else-if="activeTab === 'preview'" class="code-view preview-view" :class="{ 'markdown-view': isMarkdownPreview, 'image-preview-view': isImagePreview }">
              <div v-if="fileContent.deleted" class="inline-empty">文件已删除。</div>
              <div v-else-if="isImagePreview" class="image-preview-pane"><img v-if="!imagePreviewFailed" :src="imagePreviewUrl" :alt="selectedFilePath" @error="imagePreviewFailed = true" /><div v-else class="inline-empty">图片无法加载，可能超过 8 MiB 或格式不受支持。</div></div>
              <div v-else-if="fileContent.binary" class="inline-empty">该文件为二进制文件，暂不支持预览。</div>
              <template v-else><article v-if="isMarkdownPreview" class="markdown-content" v-html="renderedMarkdown"></article><pre v-else class="highlighted-source" :class="{ wrapped: settings.wordWrap }"><code v-html="highlightedPreview"></code></pre><div v-if="fileContent.truncated" class="truncate-note">文件较大，预览仅显示前 512 KB。</div></template>
            </div>
            <div v-else class="ai-panel ai-chat-panel">
              <div class="ai-chat-heading"><div><strong>AI 修改助手</strong><small>{{ settings.model || '尚未配置模型' }}</small></div><div class="ai-chat-tools"><div class="ai-scope-switch"><button :class="{ active: aiScope === 'file' }" @click="setAIScope('file')">当前文件</button><button :class="{ active: aiScope === 'all' }" @click="setAIScope('all')">全部修改 {{ selectedRepo.files.length }}</button></div><button v-if="aiMessages.length" class="ai-clear-button" title="清空对话" aria-label="清空对话" @click="clearAIConversation">↺</button></div></div>
              <div v-if="!settings.baseUrl || !settings.model" class="ai-config-note">先配置模型服务，才能开始总结和追问。<button class="text-button" @click="page = 'settings'">前往模型设置</button></div>
              <div ref="aiMessagesElement" class="ai-conversation">
                <div v-if="!aiMessages.length" class="ai-chat-empty"><div class="sparkle">✦</div><h3>{{ aiScope === 'file' ? '总结当前文件的修改' : '总结仓库全部修改' }}</h3><p>{{ aiScope === 'file' ? selectedFilePath : `将分析 ${selectedRepo.files.length} 个变更文件，并在对话中继续追问。` }}</p><button class="primary-button" :disabled="aiBusy || !settings.baseUrl || !settings.model || (aiScope === 'all' && !selectedRepo.files.length)" @click="startAISummary(aiScope)">{{ aiBusy ? '分析中…' : aiScope === 'file' ? '开始总结当前文件' : `总结全部 ${selectedRepo.files.length} 个文件` }}</button></div>
                <div v-for="(message, index) in aiMessages" :key="index" class="ai-turn" :class="message.role"><span class="ai-avatar">{{ message.role === 'assistant' ? '✦' : '我' }}</span><div class="ai-bubble"><article v-if="message.role === 'assistant'" class="markdown-content ai-message-markdown" v-html="renderMarkdown(message.content, selectedRepoPath, selectedFilePath || 'README.md')"></article><p v-else>{{ message.content }}</p></div></div>
                <div v-if="aiBusy" class="ai-turn assistant"><span class="ai-avatar">✦</span><div class="ai-bubble ai-thinking">正在分析…</div></div>
              </div>
              <form class="ai-composer" @submit.prevent="sendAIMessage()"><textarea v-model="aiPrompt" rows="2" :disabled="aiBusy || !settings.baseUrl || !settings.model" placeholder="继续追问，例如：这个改动会影响哪些调用方？" @keydown.ctrl.enter.prevent="sendAIMessage()" @keydown.meta.enter.prevent="sendAIMessage()"></textarea><button class="primary-button" type="submit" :disabled="aiBusy || !aiPrompt.trim() || !settings.baseUrl || !settings.model">{{ aiBusy ? '思考中…' : '发送' }}<span>↗</span></button></form>
              <div class="ai-chat-foot">{{ aiScope === 'file' ? `上下文：${selectedFilePath}` : `上下文：全部 ${selectedRepo.files.length} 个变更文件` }} · diff 最大 512 KB</div>
            </div>
          </template>
          <div v-else-if="activeTab !== 'terminal' && !selectedFilePath" class="repo-overview"><div class="overview-card"><span class="overview-icon">⌘</span><div><small>当前分支</small><strong>{{ selectedRepo.branch }}</strong></div></div><div class="overview-card"><span class="overview-icon">◉</span><div><small>本地状态</small><strong>{{ selectedRepo.files.length ? `${selectedRepo.files.length} 个变更文件` : '工作区干净' }}</strong></div></div><div class="overview-card"><span class="overview-icon">⇅</span><div><small>远端状态</small><strong>{{ selectedRepo.behind ? `远端领先 ${selectedRepo.behind}` : selectedRepo.upstream ? '已同步' : '未配置 upstream' }}</strong></div></div><div class="overview-tip">选择左侧变更文件，可查看差异、预览内容和 AI 总结。</div></div>
          <div v-else-if="activeTab !== 'terminal'" class="loading-view"><span class="spinner"></span>正在读取文件…</div>
        </template>
        <div v-else class="empty-state welcome"><div class="welcome-mark">M</div><span class="eyebrow">LOCAL GIT WORKSPACE</span><h1>所有仓库，<br />一览无余。</h1><p>添加一个监控目录，MulitGit 会自动发现其中的仓库，集中查看修改并了解远端动态。</p><button class="primary-button" @click="addRoot">＋ 添加监控目录</button><div class="welcome-foot">本地运行 · Git 操作由你确认</div></div>
      </section>
    </section>
    <div v-if="error || notice" class="toast-stack"><div v-if="error" class="toast error-toast"><span>!</span>{{ error }}<button @click="error = ''">×</button></div><div v-if="notice" class="toast notice-toast"><span>✓</span>{{ notice }}<button @click="notice = ''">×</button></div></div>
  </main>
</template>
