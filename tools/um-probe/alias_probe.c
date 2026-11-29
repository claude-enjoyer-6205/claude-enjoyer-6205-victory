/* Probe for the VkMemoryAliasInfoRADV path of the patched RADV (VIctory-xmem patches/mesa.patch).
 * Native Linux; mirrors what crates/victory-gpu/src/um.rs::load() does under Wine:
 * allocate exportable HOST_VISIBLE|COHERENT|CACHED memory, map it, show it at an address of ours
 * (vkMapMemory2 + alias info), check a write through the window reads back at the alias,
 * declare an alias space (protection = VK_MEMORY_ALIAS_SPACE_BIT_RADV), hide the alias again. */
#include <dlfcn.h>
#include <stdio.h>
#include <stdint.h>
#include <string.h>
#include <sys/mman.h>
#include <vulkan/vulkan.h>

#define VK_STRUCTURE_TYPE_MEMORY_ALIAS_INFO_RADV ((VkStructureType)1000999001)
#define VK_MEMORY_ALIAS_SPACE_BIT_RADV 0x80000000u
typedef struct { VkStructureType sType; const void *pNext; void *pAddress; VkDeviceSize size; uint32_t protection; } AliasInfo;

#define GET(n) PFN_##n p##n = (PFN_##n)gipa(inst, #n)
int main(void) {
  void *lib = dlopen("libvulkan.so.1", RTLD_NOW);
  if (!lib) { puts("no libvulkan"); return 1; }
  PFN_vkGetInstanceProcAddr gipa = (PFN_vkGetInstanceProcAddr)dlsym(lib, "vkGetInstanceProcAddr");
  VkInstance inst = 0;
  PFN_vkCreateInstance pvkCreateInstance = (PFN_vkCreateInstance)gipa(NULL, "vkCreateInstance");
  VkApplicationInfo app = { VK_STRUCTURE_TYPE_APPLICATION_INFO, 0, "probe", 0, "probe", 0, VK_API_VERSION_1_4 };
  VkInstanceCreateInfo ici = { VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, 0, 0, &app };
  if (pvkCreateInstance(&ici, 0, &inst)) { puts("no instance"); return 1; }
  GET(vkEnumeratePhysicalDevices); GET(vkGetPhysicalDeviceProperties2); GET(vkGetPhysicalDeviceMemoryProperties);
  GET(vkCreateDevice); GET(vkAllocateMemory); GET(vkMapMemory); GET(vkMapMemory2); GET(vkUnmapMemory2); GET(vkFreeMemory);
  uint32_t n = 4; VkPhysicalDevice pd[4]; pvkEnumeratePhysicalDevices(inst, &n, pd);
  VkPhysicalDeviceDriverProperties drv = { VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES };
  VkPhysicalDeviceProperties2 p2 = { VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, &drv };
  pvkGetPhysicalDeviceProperties2(pd[0], &p2);
  printf("device: %s type=%d (%s)\n", p2.properties.deviceName, p2.properties.deviceType, drv.driverInfo);
  VkPhysicalDeviceMemoryProperties mp; pvkGetPhysicalDeviceMemoryProperties(pd[0], &mp);
  int ram = -1;
  for (uint32_t i = 0; i < mp.memoryTypeCount; i++)
    if (mp.memoryTypes[i].propertyFlags == (VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT|VK_MEMORY_PROPERTY_HOST_COHERENT_BIT|VK_MEMORY_PROPERTY_HOST_CACHED_BIT)) { ram = i; break; }
  printf("HOST_VISIBLE|COHERENT|CACHED type: %d\n", ram);
  if (ram < 0) return 1;
  float prio = 1; VkDeviceQueueCreateInfo q = { VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, 0, 0, 0, 1, &prio };
  const char *ext[] = { "VK_KHR_external_memory_fd" };
  VkDeviceCreateInfo dci = { VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, 0, 0, 1, &q, 0, 0, 1, ext };
  VkDevice dev; if (pvkCreateDevice(pd[0], &dci, 0, &dev)) { puts("no device"); return 1; }
  const size_t K64 = 64 << 10;
  VkExportMemoryAllocateInfo exp = { VK_STRUCTURE_TYPE_EXPORT_MEMORY_ALLOCATE_INFO, 0, VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT };
  VkMemoryAllocateInfo mai = { VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, &exp, 4 * K64, ram };
  VkDeviceMemory mem; if (pvkAllocateMemory(dev, &mai, 0, &mem)) { puts("alloc failed"); return 1; }
  void *window = 0; if (pvkMapMemory(dev, mem, 0, VK_WHOLE_SIZE, 0, &window)) { puts("map failed"); return 1; }
  /* An address of ours, as Wine's VirtualAlloc would give. */
  void *at = mmap(0, 4 * K64, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0);
  AliasInfo alias = { VK_STRUCTURE_TYPE_MEMORY_ALIAS_INFO_RADV, 0, at, 0, 3 };
  VkMemoryMapInfo mi = { VK_STRUCTURE_TYPE_MEMORY_MAP_INFO, &alias, 0, mem, K64, 2 * K64 };
  void *out = 0; VkResult r = pvkMapMemory2(dev, &mi, &out);
  printf("alias map: result=%d out==at:%d\n", r, out == at);
  int ok = 0;
  if (!r && out == at) {
    ((volatile uint64_t *)((char *)window + K64))[0] = 0x756e696669656421ull;
    ok = ((volatile uint64_t *)at)[0] == 0x756e696669656421ull;
    ((volatile uint64_t *)at)[1] = 42;
    ok = ok && ((volatile uint64_t *)((char *)window + K64))[1] == 42;
  }
  printf("window<->alias coherent: %s\n", ok ? "yes" : "NO");
  /* Declare an alias space (um.rs declare()): 1 GiB reserved range. */
  size_t span = 1ull << 30;
  void *space = mmap(0, span, PROT_NONE, MAP_PRIVATE|MAP_ANONYMOUS|MAP_NORESERVE, -1, 0);
  AliasInfo decl = { VK_STRUCTURE_TYPE_MEMORY_ALIAS_INFO_RADV, 0, space, 0, VK_MEMORY_ALIAS_SPACE_BIT_RADV };
  VkMemoryMapInfo di = { VK_STRUCTURE_TYPE_MEMORY_MAP_INFO, &decl, 0, mem, 0, span };
  r = pvkMapMemory2(dev, &di, &out);
  printf("alias space declare: result=%d\n", r);
  AliasInfo un = { VK_STRUCTURE_TYPE_MEMORY_ALIAS_INFO_RADV, 0, at, 2 * K64, 0 };
  VkMemoryUnmapInfo ui = { VK_STRUCTURE_TYPE_MEMORY_UNMAP_INFO, &un, 0, mem };
  r = pvkUnmapMemory2(dev, &ui);
  printf("alias unmap: result=%d\n", r);
  printf("PROBE %s\n", ok ? "PASS" : "FAIL");
  return !ok;
}
