<template>
  <div v-if="ok" v-for="x in xs" id="b" class="a">привет 😀 {{x}}</div>
  <p v-text="t">ё 😀</p>
  <MyComp></MyComp>
</template>
<script>
export default { methods: { f() { this.$emit("go") } } }
</script>
