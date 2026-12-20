<!--
  设置里的一行:左边是名字(可带「?」说明),右边是开关 / 下拉框 / 按钮(默认插槽)。
  样式(.set-row / .set-label)在 App.vue 的全局样式里。
  以前每一行都是手写的 s-row + 内联 style,同一个样子抄了十几遍,间距各不相同。
-->
<template>
  <div :class="['set-row', { stack }]">
    <span class="set-label">
      <label v-if="labelFor" :for="labelFor">{{ label }}</label>
      <template v-else>{{ label }}</template>
      <HelpTip v-if="help" :text="help" />
      <slot name="after-label"></slot>
    </span>
    <slot></slot>
  </div>
</template>

<script setup lang="ts">
import HelpTip from "./HelpTip.vue";

/** `stack`:名字一行、控件一行(长下拉框、带按钮的输入框用)。 */
defineProps<{ label: string; help?: string; labelFor?: string; stack?: boolean }>();
</script>
