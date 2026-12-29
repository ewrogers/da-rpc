.intel_syntax noprefix
.text
# Addresses below are relative to the beginning of this local assembly listing.
start:
.set video, start + 0x42e7e0 - 0x554aa8
.set begin_canvas, start + 0x44b160 - 0x554aa8
.set end_canvas, start + 0x44b1b0 - 0x554aa8
.set blit, start + 0x451e40 - 0x554aa8
.set present, start + 0x5942d0 - 0x554aa8
.set finish, start + 0x5550a9 - 0x554aa8
# Existing cursor frame owns locals down to ebp-0x37c.
# Keep a presentation-only view of the VideoSystem prefix at ebp-0x80.
call video
push esi
push edi
mov esi, eax
lea edi, [ebp-0x80]
mov ecx, 16
rep movsd
pop edi
pop esi
mov edx, [ebp-0x36c]
mov ecx, [edx+0x258]
mov eax, [ebp-0x5c]
mov [ebp-0x5c], ecx
mov [ebp-0x40], eax
call begin_canvas
push 0
push 0
push 0
push dword ptr [ebp-0x40]
mov ecx, [ebp-0x5c]
call blit
test eax, eax
js close_canvas
# Client clipped destination and cursor source in the original prologue.
mov edx, [ebp-0x36c]
cmp word ptr [edx+0x290], 0
jle scene_only
mov eax, [edx+0x27c]
cmp eax, 16
jae scene_only
mov ecx, [ebp-0x24]
cmp ecx, [ebp-0x1c]
jge scene_only
mov ecx, [ebp-0x20]
cmp ecx, [ebp-0x18]
jge scene_only
push 1
lea ecx, [ebp-0x24]
push ecx
lea ecx, [ebp-0x14]
push ecx
push dword ptr [edx+eax*4+0x194]
mov ecx, [ebp-0x5c]
call blit
jmp close_canvas
scene_only:
xor eax, eax
close_canvas:
push eax
mov ecx, [ebp-0x5c]
call end_canvas
pop eax
test eax, eax
js retry
lea ecx, [ebp-0x80]
call present
jmp finish
retry:
mov ecx, [ebp-0x36c]
mov byte ptr [ecx+0x298], 1
jmp finish
