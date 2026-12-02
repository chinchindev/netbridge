import {test,expect} from '@playwright/test';

test('compares saved and draft routes, invalidates stale results and tests live path',async({page},info)=>{
 await page.goto('/');
 await page.getByRole('button',{name:'Quy tắc',exact:true}).click();
 const host='lab.example.org',input=page.getByRole('textbox',{name:'Hostname cần thử'});
 await input.fill(host);
 await page.getByRole('button',{name:'Kiểm tra quy tắc'}).click();
 await expect(page.locator('.probe-result')).toContainText('Internet USB');
 await page.locator('#rule-pattern').fill(host);
 await page.getByRole('button',{name:'Thêm',exact:true}).click();
 await page.getByRole('button',{name:host,exact:true}).waitFor();
 await page.screenshot({path:info.outputPath('rules.png')});
 await expect(page.locator('.probe-result')).toHaveCount(0);
 await expect(page.locator('.rule-row').last()).toContainText('bị che');
 await page.getByRole('button',{name:'Đưa '+host+' lên',exact:true}).click();
 await expect(page.locator('.rule-pattern').nth(3)).toHaveText(host);
 await page.getByRole('button',{name:'Đưa '+host+' lên',exact:true}).click();
 await expect(page.locator('.rule-pattern').nth(2)).toHaveText(host);
 await page.getByRole('button',{name:'Kiểm tra quy tắc'}).click();
 await expect(page.locator('.probe-result')).toContainText('Đã lưu');
 await expect(page.locator('.probe-result')).toContainText('Internet USB');
 await expect(page.locator('.probe-result')).toContainText('LAN nội bộ');
 await page.getByRole('button',{name:'Thử kết nối thực tế'}).click();
 await expect(page.locator('.website-check')).toContainText('TLS');
 await input.fill('different.example.org');
 await expect(page.locator('.website-check')).toHaveCount(0);
 await expect(page.locator('.probe-result')).toHaveCount(0);
});

test('reviews Teams events around a selected incident time',async({page},info)=>{
 await page.goto('/');
 await page.getByRole('button',{name:'Giám sát mạng',exact:true}).click();
 await page.getByRole('heading',{name:'Dòng thời gian sự cố'}).scrollIntoViewIfNeeded();
 await page.screenshot({path:info.outputPath('monitor.png')});
 await page.getByRole('button',{name:'Xem sự cố',exact:true}).click({timeout:3000});
 await expect(page.locator('.incident-results')).toContainText('ms-teams.exe');
});

test('marks the click time after an idle monitor and opens the timeline',async({page},info)=>{
 await page.clock.install({time:new Date(2026,11,2,10,0)});
 await page.goto('/');
 await page.getByRole('button',{name:'Giám sát mạng',exact:true}).click();
 await page.getByRole('heading',{name:'Dòng thời gian sự cố'}).scrollIntoViewIfNeeded();
 await page.screenshot({path:info.outputPath('timeline.png')});
 await page.clock.fastForward(20*60*1000);
 await page.getByRole('button',{name:'Vừa mất kết nối',exact:true}).click({timeout:2500});
 await expect(page.locator('#incident-time')).toHaveValue(/T10:20/);
 await expect(page.locator('.incident-highlights')).toContainText('Đánh dấu mất kết nối');
 await page.screenshot({path:info.outputPath('marked.png')});
 await page.getByText('Chi tiết socket',{exact:false}).first().click();
 await expect(page.locator('.incident-results')).toContainText('ms-teams.exe');
 await page.getByRole('button',{name:'7 ngày',exact:true}).click();
 await expect(page.locator('.stability-report')).toContainText('Ethernet');
 await page.locator('.stability-report').scrollIntoViewIfNeeded();
 await page.screenshot({path:info.outputPath('report.png')});
});

test('pasted web links use the hostname for routing and the scheme and port for the probe',async({page,context},info)=>{
 await context.grantPermissions(['clipboard-read','clipboard-write']);
 await page.goto('/');
 await page.getByRole('button',{name:'Quy tắc',exact:true}).click();
 const input=page.getByRole('textbox',{name:'Hostname cần thử'});
 await page.evaluate(()=>navigator.clipboard.writeText('https://portal.example.test/'));
 await input.focus();await input.press('Control+v');
 await expect(input).toHaveValue('https://portal.example.test/');
 const check=page.getByRole('button',{name:'Thử kết nối thực tế',exact:true});
 await check.click();
 await expect(page.locator('.website-check')).toBeVisible();
 await page.locator('.probe-panel').screenshot({path:info.outputPath('paste.png')});
 await expect(page.locator('.website-check li').first()).toContainText('portal.example.test:443');
 await expect(page.locator('.website-check')).toContainText('TLS');
 await input.press('Enter');
 await expect(page.locator('.probe-result')).toContainText('LAN nội bộ');
 await input.fill('http://PORTAL.example.test:8080/group/repo?sample=private#tab');
 await check.click();
 const details=page.locator('.website-check');
 await expect(details).toContainText('portal.example.test:8080');
 await expect(details).not.toContainText('private');
 await expect(details).not.toContainText('TLS');
 await input.fill('https://portal.example.test:8443/repo');
 await check.click();await expect(details).toContainText('portal.example.test:8443');
 await expect(details).toContainText('TLS');
 await input.fill('file:///folder/report');
 await check.click();await expect(page.locator('.probe-panel [role=alert]')).toBeVisible();
 await expect(details).toHaveCount(0);
});
