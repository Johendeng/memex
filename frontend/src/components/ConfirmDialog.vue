<template>
  <div v-if="s.visible" class="dlg-overlay" @keydown.esc="onEsc" tabindex="-1" ref="overlay">
    <div class="dlg" role="dialog" aria-modal="true" :aria-label="s.title">
      <div class="dlg-title">{{ s.title }}</div>
      <div class="dlg-message">{{ s.message }}</div>
      <div class="dlg-actions">
        <button v-if="s.mode === 'confirm'" class="dlg-btn" @click="onCancel">{{ s.cancelText }}</button>
        <button class="dlg-btn dlg-btn-primary" :class="{ 'dlg-btn-danger': s.danger }" @click="onConfirm">{{ s.confirmText }}</button>
      </div>
    </div>
  </div>
</template>

<script setup>
import { nextTick, ref } from 'vue'
import { dialogState, dialogConfirm, dialogCancel } from '../dialog.js'

const s = dialogState()
const overlay = ref(null)

function onConfirm() { dialogConfirm() }
function onCancel() { dialogCancel() }
function onEsc() { if (s.mode === 'confirm') dialogCancel() }

// Focus the overlay so Esc works without an extra click.
if (s.visible) {
  nextTick(() => overlay.value?.focus())
}
</script>

<style scoped>
.dlg-overlay {
  position: fixed;
  inset: 0;
  background: rgba(0, 0, 0, 0.5);
  display: flex;
  align-items: center;
  justify-content: center;
  z-index: 2000;
  outline: none;
}
.dlg {
  background: var(--bg-elevated, #1e2228);
  border: 1px solid var(--border, #333);
  border-radius: 10px;
  box-shadow: 0 12px 40px rgba(0, 0, 0, 0.5);
  min-width: 340px;
  max-width: 460px;
  padding: 18px 20px;
}
.dlg-title {
  font-size: 14px;
  font-weight: 600;
  color: var(--text-primary, #e0e0e0);
  margin-bottom: 10px;
}
.dlg-message {
  font-size: 13px;
  color: var(--text-secondary, #aaa);
  white-space: pre-wrap;
  line-height: 1.6;
  margin-bottom: 16px;
}
.dlg-actions {
  display: flex;
  justify-content: flex-end;
  gap: 10px;
}
.dlg-btn {
  padding: 7px 16px;
  border-radius: 6px;
  border: 1px solid var(--border, #333);
  background: transparent;
  color: var(--text-primary, #e0e0e0);
  font-size: 13px;
  cursor: pointer;
}
.dlg-btn:hover { border-color: var(--accent, #f59e0b); }
.dlg-btn-primary {
  background: var(--accent, #f59e0b);
  border-color: var(--accent, #f59e0b);
  color: #1a1200;
  font-weight: 600;
}
.dlg-btn-primary:hover { filter: brightness(1.1); }
.dlg-btn-danger {
  background: #d93025;
  border-color: #d93025;
  color: #fff;
}
.dlg-btn-danger:hover { filter: brightness(1.1); }
</style>
