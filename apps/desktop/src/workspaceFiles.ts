import { invoke } from '@tauri-apps/api/core'

export interface SourceFolder { id: string; name: string }
export interface SourceEntry { name: string; path: string; directory: boolean }
export interface FolderAccess { name: string; revision: string }
export const getFolderAccess = (conversation: string) =>
  invoke<FolderAccess | null>('folder_access', { conversation })
export const setFolderAccess = (conversation: string, folderId: string | null, expected: string | null) =>
  invoke<FolderAccess | null>('set_folder_access', { conversation, folderId, expected })

export const openSourceFolder = () => invoke<SourceFolder | null>('open_source_folder')
export const closeSourceFolder = (folderId: string) => invoke<void>('close_source_folder', { folderId })
export const listSourceFolder = (folderId: string, path: string) => invoke<SourceEntry[]>('list_source_folder', { folderId, path })

export async function readSourceFile(folderId: string, path: string) {
  const response = await invoke<ArrayBuffer | number[]>('read_source_file', { folderId, path })
  const bytes = Array.isArray(response) ? Uint8Array.from(response) : response
  return new File([bytes], path.slice(path.lastIndexOf('/') + 1))
}
