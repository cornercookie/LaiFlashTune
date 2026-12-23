import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { SMART_FIELDS, OPS, changeField, checkSpec, emptySpec, fieldType } from './smartSpec.ts';

// 前端欄位表要跟 Rust smart.rs 的白名單一致
const rust = readFileSync(new URL('../../src-tauri/src/smart.rs', import.meta.url), 'utf8');
const block = rust.slice(rust.indexOf('pub const FIELDS'), rust.indexOf('];', rust.indexOf('pub const FIELDS')));
const rustFields = [...block.matchAll(/\("([a-z_]+)", FieldType::(Text|Number|Date)\)/g)].map((m) => [m[1], m[2].toLowerCase()]);
assert.deepEqual(SMART_FIELDS.map((f) => [f.key, f.type]), rustFields);

assert.deepEqual(OPS.text.map((o) => o.key), ['contains', 'eq', 'neq']);
assert.deepEqual(OPS.number.map((o) => o.key), ['gt', 'lt', 'between']);
assert.equal(fieldType('year'), 'number');

// 換到不同型別的欄位：運算子換成該型別的第一個、值清空
assert.deepEqual(changeField({ field: 'genre', op: 'contains', value: 'Rock' }, 'year'), { field: 'year', op: 'gt', value: '', value2: null });
assert.deepEqual(changeField({ field: 'genre', op: 'eq', value: 'Rock' }, 'artist'), { field: 'artist', op: 'eq', value: 'Rock', value2: null });

assert.equal(checkSpec(emptySpec()), '「包含」要填文字');
assert.equal(checkSpec({ ...emptySpec(), rules: [{ field: 'year', op: 'gt', value: 'abc' }] }), '數字條件要填數字');
assert.equal(checkSpec({ ...emptySpec(), rules: [{ field: 'added_at', op: 'between', value: '2024-01-01', value2: '' }] }), '日期條件要填 YYYY-MM-DD');
assert.equal(checkSpec({ ...emptySpec(), rules: [{ field: 'genre', op: 'contains', value: 'Rock' }, { field: 'year', op: 'gt', value: '2000' }], limit: 50 }), null);
assert.equal(checkSpec({ ...emptySpec(), rules: [], limit: 0 }), '上限要在 1 到 100000 首之間');
console.log('smartSpec tests passed');
