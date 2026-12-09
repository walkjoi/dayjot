import { cleanup, render } from '@testing-library/react'
import type { ReactElement } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { NoteWindowContent } from './note-window-content'

const setWindowTitle = vi.hoisted(() => vi.fn())

vi.mock('@/lib/windows/window-title', () => ({ setWindowTitle }))
vi.mock('@/providers/settings-provider', () => ({
  useSettings: () => ({ settings: { dateFormat: 'mdy' } }),
}))
vi.mock('@/routing/router', () => ({
  useRouter: () => ({ route: { kind: 'note', path: 'notes/diary.md' } }),
}))
vi.mock('@/hooks/use-note-row', () => ({
  useNoteRow: () => ({ title: 'Private diary' }),
}))
vi.mock('@/components/route-content', () => ({
  RouteContent: (): ReactElement => <div />,
}))
vi.mock('@/components/single-note-view', () => ({
  SingleNoteView: (): ReactElement => <div />,
}))

beforeEach(() => {
  setWindowTitle.mockClear()
})

afterEach(cleanup)

describe('NoteWindowContent', () => {
  it('titles the OS window after its note', () => {
    render(<NoteWindowContent />)
    expect(setWindowTitle).toHaveBeenLastCalledWith('Private diary')
  })
})
