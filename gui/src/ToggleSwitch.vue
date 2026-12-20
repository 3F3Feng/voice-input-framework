<!--
  开关。样式(.toggle / .slider)是全局的,首启向导里手写的开关也用它。
  先发 update:modelValue 再发 change:父组件的 change 处理函数里读到的已经是新值,
  和原来原生 checkbox 上 v-model + @change 的先后一致。
-->
<template>
  <label class="toggle">
    <input :id="id" type="checkbox" :checked="modelValue" :disabled="disabled" @change="onChange" />
    <span class="slider"></span>
  </label>
</template>

<script setup lang="ts">
defineProps<{ modelValue: boolean; disabled?: boolean; id?: string }>();
const emit = defineEmits<{
  (e: "update:modelValue", value: boolean): void;
  (e: "change", value: boolean): void;
}>();

function onChange(e: Event) {
  const on = (e.target as HTMLInputElement).checked;
  emit("update:modelValue", on);
  emit("change", on);
}
</script>
