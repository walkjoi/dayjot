import type { DatabaseSync } from 'node:sqlite'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { setBridge } from '../ipc/bridge'
import { parseSearchQuery } from './filter-query'
import { searchWithFilters } from './filtered-search'
import { applyProjection, connectIndex, openMigratedIndex, project } from './flow-test-harness'
import { parseHighlights } from './search'

/** Body search in scripts written without spaces, against the real schema and FTS table. */
describe('unsegmented-script body search', () => {
  let database: DatabaseSync

  function addNote(path: string, title: string, body: string, mtime: number): void {
    applyProjection(database, project(path, `# ${title}\n\n${body}\n`, mtime))
    database
      .prepare('INSERT INTO search_fts(path, title, body) VALUES (?, ?, ?)')
      .run(path, title, body)
  }

  async function paths(query: string): Promise<string[]> {
    return (await searchWithFilters(parseSearchQuery(query))).map((hit) => hit.path)
  }

  beforeEach(() => {
    database = openMigratedIndex()
    connectIndex(database)
    addNote('notes/walk.md', 'Walk', '今天天气很好，下午去公园散步', 1)
    addNote('notes/trip.md', 'Plans', 'Trip ideas: 下个月去东京旅行', 2)
    addNote('notes/strip.md', 'Comics', 'striptease 东京', 3)
  })

  afterEach(() => {
    setBridge(null)
    database.close()
  })

  it('finds a two-character word inside a sentence', async () => {
    expect(await paths('天气')).toEqual(['notes/walk.md'])
    expect(await paths('公园')).toEqual(['notes/walk.md'])
    expect(await paths('下雨')).toEqual([])
  })

  it('requires every term, and keeps Latin terms on word boundaries', async () => {
    expect(await paths('天气 公园')).toEqual(['notes/walk.md'])
    expect(await paths('天气 东京')).toEqual([])
    expect(await paths('trip 东京')).toEqual(['notes/trip.md'])
  })

  it('leaves Latin-only search on plain FTS', async () => {
    expect(await paths('ideas')).toEqual(['notes/trip.md'])
    expect(await paths('ide')).toEqual([])
  })

  it('returns a highlighted excerpt around the match', async () => {
    const long = `${'前'.repeat(50)}咖啡${'后'.repeat(80)}`
    addNote('notes/long.md', 'Long', long, 4)
    const [hit] = await searchWithFilters(parseSearchQuery('咖啡'))
    expect(parseHighlights(hit?.snippet ?? '')).toEqual([
      { text: `…${'前'.repeat(20)}`, highlighted: false },
      { text: '咖啡', highlighted: true },
      { text: `${'后'.repeat(38)}…`, highlighted: false },
    ])
  })

  it('ranks a title match above a body match', async () => {
    addNote('notes/title.md', '天气记录', 'unrelated', 0)
    expect(await paths('天气')).toEqual(['notes/title.md', 'notes/walk.md'])
  })
})
