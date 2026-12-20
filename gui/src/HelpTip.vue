<!--
  「?」说明。以前设置里几乎每个开关下面都挂着一两行说明,一直显示,一页要滚好几屏,
  真正要看的警告反而淹没在里面。现在收进这里:鼠标放上去、或者用 Tab 移到「?」上时显示,
  点一下也能打开(macOS 的 WebView 点按钮不给焦点,靠这个)。

  弹出框按最近的定位祖先(设置行 .set-row、提示行 .card-note,都是 position: relative)
  铺满整行宽度,所以 400px 宽的窗口里也不会被挤出屏幕。
-->
<template>
  <span class="help" :class="{ pinned }" @mouseleave="pinned = false" @focusout="pinned = false">
    <button type="button" class="help-btn" :aria-label="t('说明', 'More info')" :aria-expanded="pinned"
      @click.stop.prevent="pinned = !pinned">?</button>
    <span class="help-pop" role="tooltip">{{ text }}</span>
  </span>
</template>

<script setup lang="ts">
import { ref } from "vue";
import { t } from "./i18n";

defineProps<{ text: string }>();
const pinned = ref(false);
</script>

<style scoped>
.help { display: inline-flex; flex-shrink: 0; }
.help-btn { width: 15px; height: 15px; border-radius: 50%; border: 1px solid var(--border-strong); background: none; color: var(--muted); font-size: 0.58rem; line-height: 13px; padding: 0; cursor: help; font-family: inherit; }
.help-btn:hover, .help.pinned .help-btn, .help-btn:focus-visible { color: var(--blue); border-color: var(--blue); outline: none; }
.help-pop { display: none; position: absolute; left: 6px; right: 6px; top: calc(100% - 2px); z-index: 20; background: var(--popover); color: var(--text); font-size: 0.68rem; font-weight: normal; line-height: 1.55; text-align: left; white-space: pre-line; padding: 8px 10px; border: 1px solid var(--border); border-radius: 8px; box-shadow: 0 6px 20px rgba(0, 0, 0, 0.35); user-select: text; -webkit-user-select: text; }
.help:hover .help-pop, .help:focus-within .help-pop, .help.pinned .help-pop { display: block; }
</style>
