import { invoke } from '@tauri-apps/api/core'
import { useEffect, useState } from 'react'

export interface SourceFolder { id: string; name: string }
export interface SourceEntry { name: string; path: string; directory: boolean }
export interface FolderAccess { name: string; revision: string; root: string; commands: boolean }
export const getFolderAccess = (conversation: string) =>
  invoke<FolderAccess | null>('folder_access', { conversation })
export const setFolderAccess = (conversation: string, folderId: string | null, expected: string | null) =>
  invoke<FolderAccess | null>('set_folder_access', { conversation, folderId, expected })
const setFolderCommands = (conversation: string, expected: string, enabled: boolean) =>
  invoke<FolderAccess>('set_folder_commands', { conversation, expected, enabled })

interface FolderAccessState {
  conversation: string
  access?: FolderAccess | null
  pending: boolean
  error: string
}

export function useFolderAccess(conversation?: string) {
  const [state, setState] = useState<FolderAccessState>()
  const current = state?.conversation === conversation ? state : undefined
  useEffect(() => {
    if (!conversation) return
    let active = true
    const loading = { conversation, pending: false, error: '' }
    setState(loading)
    getFolderAccess(conversation).then(access => { if (active) setState({ ...loading, access }) })
      .catch(error => { if (active) setState({ ...loading, error: String(error) }) })
    return () => { active = false }
  }, [conversation])

  async function change(save: (room: string, access: FolderAccess | null) => Promise<FolderAccess | null>) {
    if (!current || current.pending || current.access === undefined) return
    const updating = { ...current, pending: true, error: '' }
    setState(updating)
    let access: FolderAccess | null | undefined
    let error = ''
    try {
      access = await save(current.conversation, current.access)
    } catch (problem) {
      error = String(problem)
      try { access = await getFolderAccess(current.conversation) } catch { /* Keep the original error visible. */ }
    }
    setState(latest => latest === updating ? { ...updating, access, pending: false, error } : latest)
  }

  return {
    access: current?.access,
    pending: current?.pending ?? false,
    error: current?.error ?? '',
    changeFolder: (id: string | null) => change((room, access) => setFolderAccess(room, id, access?.revision ?? null)),
    changeCommands: (enabled: boolean) => change(async (room, access) => access && setFolderCommands(room, access.revision, enabled)),
  }
}

export const openSourceFolder = () => invoke<SourceFolder | null>('open_source_folder')
export const closeSourceFolder = (folderId: string) => invoke<void>('close_source_folder', { folderId })
export const listSourceFolder = (folderId: string, path: string) => invoke<SourceEntry[]>('list_source_folder', { folderId, path })

export async function readSourceFile(folderId: string, path: string) {
  const response = await invoke<ArrayBuffer | number[]>('read_source_file', { folderId, path })
  const bytes = Array.isArray(response) ? Uint8Array.from(response) : response
  return new File([bytes], path.slice(path.lastIndexOf('/') + 1))
}
