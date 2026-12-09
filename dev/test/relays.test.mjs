import assert from 'node:assert/strict'
import {readFile} from 'node:fs/promises'
import test from 'node:test'
import vm from 'node:vm'

test('each relay can reset its own pending retry', async () => {
  const script = await readFile(new URL('../../static/view.js', import.meta.url), 'utf8')
  const window = {}
  const h = (type, props, children) => ({type, props, children})
  const Quasar = new Proxy({}, {get: (_, name) => name})
  vm.runInNewContext(script, {window, Vue: {h}, Quasar})
  const relays = ['wss://healthy.example', 'wss://waiting.example']
  const bot = {relays, relayLimit: 16, connected: [relays[0]], groups: [], nextRetry: {[relays[1]]: 100}}
  const state = {bot, relayUrl: '', users: [], cursors: [0], nextPage: null, form: {}}
  const actions = []
  const tree = window.nostrtipbotView(state, {resetRetry: url => actions.push(url)})
  const card = (tree.children || tree.props).find(el => el?.props?.key === 'relays-heading')
  const buttons = []
  function collect(node) {
    if (!node || typeof node !== 'object') return
    if (node.props?.label === 'Reset') buttons.push(node.props)
    const children = typeof node.children === 'function' ? node.children() : node.children
    for (const child of [node.props, children].flat()) collect(child)
  }
  collect(card.children().children.default())
  assert.equal(buttons.length, 2)
  assert.equal(buttons[0].disable, true)
  assert.equal(buttons[1].disable, false)
  buttons[1].onClick()
  assert.deepEqual(actions, [relays[1]])
})
