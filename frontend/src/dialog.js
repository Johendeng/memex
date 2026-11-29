// In-app replacement for window.confirm / window.alert.
//
// The desktop shell hosts this frontend in wry (WebView2). wry does not
// implement the native JS dialog events, so window.confirm() silently
// returns false and window.alert() silently no-ops — every deletion
// confirm in the app was a silent no-op. Use these promise-based
// in-app dialogs instead (see ConfirmDialog.vue, mounted in App.vue).
import { reactive } from 'vue'

const state = reactive({
  visible: false,
  title: '',
  message: '',
  confirmText: '确定',
  cancelText: '取消',
  danger: false,
  mode: 'confirm', // 'confirm' | 'alert'
  // Type-to-confirm: the OK button stays disabled until the user types
  // exactly this string. Used for destructive actions where a misclick
  // must not be enough (permanent file deletion).
  typeToConfirm: '',
  typed: '',
})

let resolvePending = null

function close(result) {
  state.visible = false
  if (resolvePending) {
    const r = resolvePending
    resolvePending = null
    r(result)
  }
}

/**
 * Show a confirmation dialog. Resolves true (OK) or false (cancel / Esc).
 * @param {string} message
 * @param {{title?: string, confirmText?: string, cancelText?: string, danger?: boolean, typeToConfirm?: string}} [opts]
 */
export function confirmDialog(message, opts = {}) {
  if (resolvePending) close(false) // dismiss any pending dialog first
  state.mode = 'confirm'
  state.title = opts.title || '请确认'
  state.message = message
  state.confirmText = opts.confirmText || '确定'
  state.cancelText = opts.cancelText || '取消'
  state.danger = !!opts.danger
  state.typeToConfirm = opts.typeToConfirm || ''
  state.typed = ''
  state.visible = true
  return new Promise(res => { resolvePending = res })
}

/**
 * Show an alert dialog. Resolves when dismissed.
 * @param {string} message
 * @param {{title?: string, confirmText?: string}} [opts]
 */
export function alertDialog(message, opts = {}) {
  if (resolvePending) close(false)
  state.mode = 'alert'
  state.title = opts.title || '提示'
  state.message = message
  state.confirmText = opts.confirmText || '知道了'
  state.cancelText = ''
  state.danger = false
  state.typeToConfirm = ''
  state.typed = ''
  state.visible = true
  return new Promise(res => { resolvePending = res })
}

export function dialogState() { return state }
export function dialogConfirm() { close(true) }
export function dialogCancel() { close(false) }
